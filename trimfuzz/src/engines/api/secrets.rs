//! The headers that sign a user in. Their values come from environment variables. They are added to a request at the last
//! moment, and taken out of everything that comes back, so that they reach neither a file, the screen nor another program.
use super::http::{Headers, Request, Response};
use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::LazyLock;

static VARIABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\$\{(\w+)\}").expect("a valid pattern"));
/// A field that the server itself calls secret, such as the token it gives out at sign-in.
static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)("[\w-]*(?:token|secret|password|passwd|api_?key|jwt)[\w-]*"\s*:\s*)"(?:[^"\\]|\\.)*""#).expect("a valid pattern"));
const HIDDEN: &str = "[hidden]";
/// A shorter value would turn up in ordinary text, and all of that would be hidden.
const SHORTEST: usize = 6;

/// Header names, and values with `${VARIABLE}` in them.
pub type Template = BTreeMap<String, String>;

/// Who sends a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    User,
    OtherUser,
    Nobody,
}

#[derive(Default)]
pub struct Secrets {
    user: Headers,
    other: Headers,
    hidden: Vec<String>,
}

/// Refuses a sign-in that holds the secret itself, which would then be in the repository.
pub fn check(key: &str, template: &Template) -> Result<()> {
    for (name, value) in template {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) {
            bail!("`{key}`: {name:?} is not the name of a header");
        }
        if !VARIABLE.is_match(value) {
            bail!("`{key}`: the value of {name} must come from an environment variable, as in \"Bearer ${{TOKEN}}\"");
        }
    }
    Ok(())
}

/// The environment variables that a sign-in uses.
pub fn variables(template: &Template) -> impl Iterator<Item = &str> {
    template.values().flat_map(|v| VARIABLE.captures_iter(v).map(|c| c.get(1).expect("a group").as_str()))
}

impl Secrets {
    pub fn read(user: &Template, other: &Template) -> Result<Secrets> {
        let mut hidden = Vec::new();
        let mut fill = |template: &Template| -> Result<Headers> {
            let mut headers = Headers::new();
            for (name, value) in template {
                let mut filled = value.clone();
                for variable in variables(&BTreeMap::from([(name.clone(), value.clone())])) {
                    let secret = std::env::var(variable).ok().filter(|s| !s.is_empty()).with_context(|| format!("the environment variable {variable}, which signs a user in, is not set"))?;
                    if secret.len() < SHORTEST || secret.chars().any(char::is_control) {
                        bail!("the environment variable {variable} must hold at least {SHORTEST} characters, on one line");
                    }
                    filled = filled.replace(&format!("${{{variable}}}"), &secret);
                    hidden.extend([percent(&secret), serde_json::to_string(&secret)?.trim_matches('"').to_string(), secret]);
                }
                headers.push((name.clone(), filled));
            }
            Ok(headers)
        };
        let (user, other) = (fill(user)?, fill(other)?);
        if !other.is_empty() && user == other {
            bail!("`user` and `other_user` sign in as the same person");
        }
        // The longest first, in case one is a part of another.
        hidden.sort_by_key(|s| std::cmp::Reverse(s.len()));
        hidden.dedup();
        Ok(Secrets { user, other, hidden })
    }

    pub fn sign_in(&self, request: &Request, who: Who) -> Request {
        let mut request = request.clone();
        // Nobody sends none of the headers that would sign someone in, not even made-up ones.
        request.headers.retain(|(name, _)| !self.user.iter().chain(&self.other).any(|(n, _)| n.eq_ignore_ascii_case(name)));
        request.headers.extend(match who {
            Who::User => self.user.clone(),
            Who::OtherUser => self.other.clone(),
            Who::Nobody => Headers::new(),
        });
        request
    }

    pub fn hide(&self, text: &str) -> String {
        self.hidden.iter().fold(text.to_string(), |t, secret| t.replace(secret, HIDDEN))
    }

    /// For text that is shown or saved: also hides what looks like a secret of the server's own.
    pub fn hide_all(&self, text: &str) -> String {
        FIELD.replace_all(&self.hide(text), format!("${{1}}\"{HIDDEN}\"")).into_owned()
    }

    /// An answer can repeat what it was sent.
    pub fn clean(&self, mut response: Response) -> Response {
        for (_, value) in &mut response.headers {
            *value = self.hide(value);
        }
        // A body that is not text cannot hold a header's value in a form that we could find.
        if let Ok(text) = std::str::from_utf8(&response.body) {
            if self.hidden.iter().any(|s| text.contains(s)) {
                response.body = self.hide(text).into_bytes();
            }
        }
        response
    }
}

/// Everything but letters, digits and `-_.~` as `%XX`.
pub fn percent(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub fn unpercent(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let pair = bytes.get(i + 1..i + 3).filter(|_| bytes[i] == b'%').and_then(|h| super::http::from_hex(std::str::from_utf8(h).ok()?));
        out.push(pair.as_ref().map_or(bytes[i], |b| b[0]));
        i += if pair.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_a_secret_in_every_form_and_signs_each_user_in() {
        // SAFETY: no other test reads this variable.
        unsafe { std::env::set_var("API_TEST_SECRET", "s3cr\"t/x") };
        let template = Template::from([("X-Key".to_string(), "k ${API_TEST_SECRET}".to_string())]);
        let s = Secrets::read(&template, &Template::new()).unwrap();
        assert_eq!(s.hide("a s3cr\"t/x b s3cr%22t%2Fx c s3cr\\\"t/x"), "a [hidden] b [hidden] c [hidden]");
        assert_eq!(s.hide_all("{\"accessToken\": \"abc\\\"d\", \"name\": \"x\"}"), "{\"accessToken\": \"[hidden]\", \"name\": \"x\"}");
        let made_up = Request { headers: vec![("x-key".into(), "guess".into())], ..Request::get("/") };
        assert_eq!(s.sign_in(&made_up, Who::User).headers, [("X-Key".to_string(), "k s3cr\"t/x".to_string())]);
        assert!(s.sign_in(&made_up, Who::Nobody).headers.is_empty());
        assert!(Secrets::read(&template, &template).is_err_and(|e| e.to_string().contains("same person")));
    }

    #[test]
    fn a_secret_may_not_be_in_the_config() {
        assert!(check("user", &Template::from([("A".into(), "Bearer abc".into())])).is_err());
        assert!(check("user", &Template::from([("A\r\nB".into(), "${X}".into())])).is_err());
        assert!(check("user", &Template::from([("Authorization".into(), "Bearer ${X}".into())])).is_ok());
    }

    #[test]
    fn percent_signs_that_mean_nothing_stay() {
        assert_eq!(unpercent("a%2Fb%zz%"), "a/b%zz%");
        assert_eq!(unpercent(&percent("é /?%")), "é /?%");
    }
}
