//! Fuzzes an API over HTTP. [Schemathesis](https://github.com/schemathesis/schemathesis) makes up the requests, and what is
//! here starts the server, passes the requests on, decides what failed, and checks who can reach what.
use super::{Engine, Found, Options, Replayed, Summary};
use crate::config::{Config, LimitOverrides};
use crate::oracle::{Failure, Kind};
use crate::service::{check_local, Service};
use crate::store::{Saved, Store};
use anyhow::{bail, Context, Result};
use host::{Answer, Host};
use proxy::{show, Candidate, Record, MAX_BROKEN};
use secrets::{Secrets, Template, Who};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};
use steps::Case;

mod access;
pub mod discover;
mod har;
mod host;
mod http;
mod proxy;
mod schemathesis;
mod secrets;
mod steps;

/// The part of the time that the checks of who can reach what may take: one in this many, and at least a little.
const ACCESS: u32 = 5;
const ACCESS_LEAST: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Api {
    pub name: String,
    /// Where the API is. With a path, the paths of the spec follow it.
    pub url: String,
    /// How to start it. Without this it must be running.
    pub server: Option<Service>,
    /// An OpenAPI file, relative to the config file.
    spec: Option<PathBuf>,
    /// The path at which the server gives its OpenAPI spec.
    spec_url: Option<String>,
    /// The path of a GraphQL endpoint that describes itself.
    graphql: Option<String>,
    /// Recorded traffic, as globs of HAR files. With a spec it gives values that the server accepts, without one a rough spec.
    har: Option<Vec<String>>,
    /// Headers that sign a user in.
    #[serde(default)]
    pub user: Template,
    /// Headers of a second user, who must not reach what the first one made.
    #[serde(default)]
    pub other_user: Template,
    /// Operations to leave alone, such as `POST /shutdown`.
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub allow_remote: bool,
    pub limits: Option<LimitOverrides>,
}

/// Where the description of the API comes from.
pub enum Spec<'a> {
    File(&'a PathBuf),
    Url(&'a str),
    Graphql(&'a str),
    Traffic(&'a [String]),
}

impl Api {
    fn spec(&self) -> Result<Spec<'_>> {
        match (&self.spec, &self.spec_url, &self.graphql, &self.har) {
            (Some(file), None, None, _) => Ok(Spec::File(file)),
            (None, Some(path), None, _) => Ok(Spec::Url(path)),
            (None, None, Some(path), None) => Ok(Spec::Graphql(path)),
            (None, None, None, Some(patterns)) => Ok(Spec::Traffic(patterns)),
            _ => bail!("give one of `spec`, `spec_url`, `graphql` and `har`. Only `har` can also go with a spec"),
        }
    }

    /// The path in `url`, without a slash at its end.
    fn base_path(&self) -> &str {
        let rest = self.url.split_once("://").map_or("", |(_, r)| r);
        rest.find('/').map_or("", |at| rest[at..].trim_end_matches('/'))
    }

    /// The users whose access can be checked.
    fn others(&self) -> Vec<Who> {
        let mut all = Vec::new();
        if !self.user.is_empty() {
            all.push(Who::Nobody);
        }
        if !self.other_user.is_empty() {
            all.push(Who::OtherUser);
        }
        all
    }
}

impl Engine for Api {
    fn name(&self) -> &str {
        &self.name
    }

    fn check(&self, config: &Config) -> Result<()> {
        check_local(&self.url, self.allow_remote)?;
        if !self.url.starts_with("http://") {
            bail!("trimfuzz speaks only http:// to an API, not https://");
        }
        if self.url.contains(['?', '#']) {
            bail!("`url` must not have a query");
        }
        if let Spec::Url(path) | Spec::Graphql(path) = self.spec()? {
            if !path.starts_with('/') {
                bail!("{path:?} must be a path on the server, such as \"/openapi.json\"");
            }
        }
        secrets::check("user", &self.user)?;
        secrets::check("other_user", &self.other_user)?;
        if self.user.is_empty() && !self.other_user.is_empty() {
            bail!("`other_user` needs `user`, whose things it must not reach");
        }
        self.server.as_ref().map_or(Ok(()), Service::check)?;
        config.limits_with(self.limits.as_ref()).check()
    }

    fn prepare(&self, _config: &Config) -> Result<()> {
        Secrets::read(&self.user, &self.other_user)?;
        schemathesis::prepare();
        Ok(())
    }

    fn fuzz(&self, config: &Config, options: &Options, stop: &AtomicBool) -> Result<Summary> {
        let started = Instant::now();
        let store = Store::open(config, &self.name)?;
        let mut host = Host::new(config, self, stop)?;
        host.start()?;
        let others = self.others();
        let for_access = if others.is_empty() { Duration::ZERO } else { options.time / ACCESS };
        let mut record = schemathesis::fuzz(&mut host, self, &config.root, options, options.time - for_access, store.log()?)?;
        let mut summary = Summary { target: self.name.clone(), runs: record.sent, refused: record.refused, notes: notes(&record), ..Summary::default() };
        if record.lost {
            summary.notes.push("the server ended, and the run with it. With `server` in the config, trimfuzz starts it again".into());
        } else if !others.is_empty() && !host.stopped() && record.spec.operations.iter().any(|o| o.path.starts_with('/') && !o.label.contains('.')) {
            host.start()?;
            let checked = access::check_all(&mut host, &record, &others, Instant::now() + for_access.max(ACCESS_LEAST));
            match checked {
                Err(_) if host.stopped() => {}
                checked => {
                    let checked = checked?;
                    summary.notes.extend(checked.notes);
                    record.found.extend(checked.found.into_iter().map(|c| (c.id(), c)));
                }
            }
        } else if !others.is_empty() && matches!(self.spec()?, Spec::Graphql(_)) {
            summary.notes.push("who can reach what is not checked for GraphQL".into());
        }
        self.confirm(&mut host, &store, config, record, &mut summary)?;
        summary.seconds = started.elapsed().as_secs_f64();
        Ok(summary)
    }

    fn replay(&self, config: &Config, names: &[String], stop: &AtomicBool) -> Result<Vec<Replayed>> {
        let store = Store::open(config, &self.name)?;
        let mut host = Host::new(config, self, stop)?;
        let mut all = Vec::new();
        for name in store.names(names)? {
            let case = serde_json::from_slice(&store.failing_input(&name)?).with_context(|| format!("the input of {name}"))?;
            let wanted = store.failures()?.into_iter().find(|f| f.id == name).map(|f| f.failure);
            let again = self.again(&mut host, config, &case, wanted.as_ref())?;
            all.push(Replayed { name, failure: again.map(|c| self.describe(c, true)) });
        }
        Ok(all)
    }
}

/// What a person should know about how far a run came.
fn notes(record: &Record) -> Vec<String> {
    let silent: Vec<&str> = record.spec.operations.iter().map(|o| o.label.as_str()).filter(|o| !record.accepted.contains_key(*o)).collect();
    let all = record.spec.operations.len();
    let mut notes = vec![format!("{} of {all} operations accepted a request", all - silent.len())];
    if !silent.is_empty() {
        let few = silent.iter().take(10).copied().collect::<Vec<_>>().join(", ");
        notes.push(format!("never accepted one, so little of their code was reached: {few}{}", if silent.len() > 10 { ", ..." } else { "" }));
    }
    if record.alone {
        notes.push("no request used what an earlier one made, because the spec does not show which answer has the id for which path".into());
    }
    if let Some(why) = record.spec.invalid.first() {
        notes.push(format!("{} operations were left out because the spec is wrong there: {why}", record.spec.invalid.len()));
    }
    if record.denied * 2 > record.sent {
        notes.push(format!("{} of {} answers were 401 or 403. Check the headers in `user`", record.denied, record.sent));
    }
    for (operation, _) in record.broken.iter().filter(|(_, n)| **n >= MAX_BROKEN) {
        notes.push(format!("{operation} was left out after it broke the server {MAX_BROKEN} times"));
    }
    notes
}

impl Api {
    /// Runs every new failure again on a newly started server, and saves it.
    fn confirm(&self, host: &mut Host, store: &Store, config: &Config, record: Record, summary: &mut Summary) -> Result<()> {
        let known = store.failures()?;
        for (id, mut found) in record.found {
            let times = found.times;
            if let Some(saved) = known.iter().find(|k| k.id == id) {
                summary.failures.push(Found { saved: saved.clone(), times, new: false });
                continue;
            }
            // Without a server of our own the first crash ends everything, and nothing can be run again.
            let repeats = !record.lost && !host.stopped() && self.repeats(host, config, &mut found)?;
            // A busy computer can look the same as these.
            if !repeats && matches!(found.failure.kind, Kind::Hang | Kind::Memory) {
                summary.unconfirmed += 1;
                continue;
            }
            match &found.cases[0] {
                Case::Requests(r) if repeats && r.steps.len() > 1 => summary.notes.push(format!("{id} needs the {} requests before it, which are saved with it", r.steps.len() - 1)),
                _ if !repeats => summary.notes.push(format!("{id} did not happen again when its requests were sent to a new server")),
                _ => {}
            }
            let input = serde_json::to_vec_pretty(&found.cases[0])?;
            let saved = self.describe(found, repeats);
            store.save(&saved, &input)?;
            summary.failures.push(Found { saved, times, new: true });
        }
        Ok(())
    }

    /// Whether it fails again. The shortest case that does so becomes the first one.
    fn repeats(&self, host: &mut Host, config: &Config, found: &mut Candidate) -> Result<bool> {
        for i in 0..found.cases.len() {
            let again = match self.again(host, config, &found.cases[i], Some(&found.failure)) {
                Err(_) if host.stopped() => return Ok(false),
                again => again?,
            };
            if again.is_some_and(|a| a.failure == found.failure) {
                found.cases.swap(0, i);
                return Ok(true);
            }
        }
        // Nothing worked, so what is saved is the one that says most about how it came to be.
        found.cases.reverse();
        Ok(false)
    }

    /// Runs a case on a newly started server. Of several failures in one answer, the wanted one counts.
    fn again(&self, host: &mut Host, config: &Config, case: &Case, wanted: Option<&Failure>) -> Result<Option<Candidate>> {
        host.start()?;
        let requests = match case {
            Case::Access(flow) => return flow.again(host),
            Case::Requests(requests) => requests,
        };
        let mut seen = requests.run(host)?;
        if seen.answer == Answer::WasGone {
            seen.answer = Answer::Ended;
        }
        let mut all: Vec<(Failure, Option<String>)> = host.judge(&requests.operation, &seen).map(|f| (f, None)).into_iter().collect();
        // Only this needs Schemathesis.
        let by_spec = wanted.is_some_and(|w| w.kind == Kind::Spec) || matches!(self.spec()?, Spec::Graphql(_));
        if let (true, true, Answer::Got(response)) = (by_spec, all.is_empty(), &seen.answer) {
            let status = response.status;
            let reported = schemathesis::judge(host, self, &config.root, &requests.operation, &seen)?;
            all.extend(reported.iter().filter_map(|r| Some((r.failure(&requests.operation, status)?, Some(r.text().to_string())))));
        }
        let at = all.iter().position(|(f, _)| Some(f) == wanted).unwrap_or(0);
        Ok(all.into_iter().nth(at).map(|(failure, why)| Candidate {
            failure,
            cases: vec![case.clone()],
            size: seen.request.size(),
            effort: 0,
            ms: seen.took.as_millis() as u64,
            output: show(&seen, why.as_deref()),
            times: 1,
        }))
    }

    fn describe(&self, found: Candidate, repeats: bool) -> Saved {
        let id = found.id();
        let replay = format!("trimfuzz replay {} {id}", self.name);
        Saved { id, target: self.name.clone(), failure: found.failure, repeats, size: found.size, ms: found.ms, output: found.output, replay }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(rest: &str) -> String {
        Config::parse(&format!("[[api]]\nname='a'\n{rest}"), "/r".into()).map_or_else(|e| format!("{e:#}"), |_| "no error".into())
    }

    #[test]
    fn an_api_that_cannot_work_is_refused() {
        let url = "url='http://127.0.0.1:1'\n";
        assert_eq!(error(&format!("{url}spec='a.json'\nuser={{A='Bearer ${{X}}'}}")), "no error");
        for (rest, why) in [
            ("url='http://example.com'\nspec='a'".to_string(), "another computer"),
            ("url='https://localhost'\nspec='a'".into(), "only http://"),
            (url.into(), "give one of"),
            (format!("{url}spec='a'\ngraphql='/g'"), "give one of"),
            (format!("{url}spec_url='openapi.json'"), "must be a path"),
            (format!("{url}spec='a'\nuser={{A='secret'}}"), "environment variable"),
            (format!("{url}spec='a'\nother_user={{A='${{X}}'}}"), "needs `user`"),
            (format!("{url}spec='a'\nserver={{command=[]}}"), "empty"),
            (format!("{url}spec='a'\nlimits={{timeout=0}}"), "more than 0"),
            (format!("{url}spec='a'\ntypo=1"), "typo"),
        ] {
            let e = error(&rest);
            assert!(e.contains(why), "{rest}: {e}");
        }
    }
}
