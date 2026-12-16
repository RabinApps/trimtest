//! `trimtest explain <test> --graph dot|mermaid|html`: the edges that made a test selected, drawn.
//!
//! The edges are the reasons the selection already records: each static reason is a chain of files from a
//! changed file to the test (the reverse import walk, see `select.rs`), and each recorded reason names the
//! changed file whose execution selected it. Drawing those reasons, rather than walking the graph again, means
//! the picture always matches what `trimtest explain` says. A drawing shows at most [`MAX_NODES`] nodes.

use anyhow::{bail, Result};
use clap::ValueEnum;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::explain::{edge_kind, edge_label, every_file_hops, hops_of, load_selection, strs, Hop};

/// Most nodes one drawing shows. Beyond this the drawing is cut and says so.
pub(crate) const MAX_NODES: usize = 200;

const CHANGED_FILL: &str = "#fde68a";
const TARGET_FILL: &str = "#bbf7d0";

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum GraphFormat {
    /// Graphviz DOT (render with `dot -Tsvg`).
    Dot,
    /// A Mermaid flowchart, for Markdown and GitHub.
    Mermaid,
    /// One self-contained HTML page with an inline SVG. No scripts, no external resources.
    Html,
}

/// What to draw: the nodes in first-seen order, the edges kept, and how the graph was cut.
struct Drawing {
    nodes: Vec<String>,
    edges: Vec<(String, String, &'static str)>,
    changed: BTreeSet<String>,
    targets: BTreeSet<String>,
    /// The node count before the cap, when the cap cut the graph.
    truncated: Option<usize>,
}

/// Print the selection subgraph that leads to `test` (a selected test, or a changed file and the tests it pulled in).
pub(crate) fn graph(root: &Path, test: &str, format: GraphFormat, base: Option<String>) -> Result<()> {
    let target = test.trim_start_matches("./");
    let (sel, _source) = load_selection(root, &base)?;
    let drawing = build(&sel, target, &every_file(root, &sel, target)?)?;
    if let Some(total) = drawing.truncated {
        eprintln!("trimtest: graph cut to {} of {total} nodes", drawing.nodes.len());
    }
    let text = match format {
        GraphFormat::Dot => dot(&drawing),
        GraphFormat::Mermaid => mermaid(&drawing),
        GraphFormat::Html => html(&drawing, target),
    };
    print!("{text}");
    Ok(())
}

/// Is `t` a selected test to draw for `target`?
fn drawn(t: &Value, changed: &BTreeSet<String>, target: &str) -> bool {
    t["test"].as_str() == Some(target) || (changed.contains(target) && strs(&t["files"]).iter().any(|f| f == target))
}

/// The hops of the drawn chains that no import backs.
fn every_file(root: &Path, sel: &Value, target: &str) -> Result<BTreeSet<Hop>> {
    let changed: BTreeSet<String> = strs(&sel["changed"]).into_iter().collect();
    let mut wanted: BTreeMap<String, BTreeSet<Hop>> = BTreeMap::new();
    for a in sel["adapters"].as_array().into_iter().flatten() {
        for t in a["selected"].as_array().into_iter().flatten().filter(|t| t["tier"] == "static" && drawn(t, &changed, target)) {
            let hops = wanted.entry(a["adapter"].as_str().unwrap_or_default().to_string()).or_default();
            for reason in strs(&t["reasons"]).iter().filter(|r| edge_kind(r) == "static_import_chain") {
                hops.extend(hops_of(reason));
            }
        }
    }
    Ok(every_file_hops(root, &wanted)?.into_keys().collect())
}

/// The selected tests that `target` leads to, and their edges, capped at [`MAX_NODES`] nodes.
fn build(sel: &Value, target: &str, every_file: &BTreeSet<Hop>) -> Result<Drawing> {
    let changed: BTreeSet<String> = strs(&sel["changed"]).into_iter().collect();
    let mut chosen: Vec<&Value> = Vec::new();
    for a in sel["adapters"].as_array().into_iter().flatten() {
        for t in a["selected"].as_array().into_iter().flatten() {
            if drawn(t, &changed, target) {
                chosen.push(t);
            }
        }
    }
    if chosen.is_empty() {
        bail!("{target} was not selected by any test, so there is no selection graph to draw (`trimtest explain {target}` says why)");
    }

    let mut edges: Vec<(String, String, &'static str)> = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut targets = BTreeSet::new();
    let mut push = |from: &str, to: &str, label: &'static str, edges: &mut Vec<_>| {
        if from != to && seen.insert((from.to_string(), to.to_string())) {
            edges.push((from.to_string(), to.to_string(), label));
        }
    };
    for t in chosen {
        let test = t["test"].as_str().unwrap_or_default().to_string();
        let files = strs(&t["files"]);
        let mut reasons = strs(&t["reasons"]);
        if reasons.is_empty() {
            reasons.extend(t["reason"].as_str().map(String::from));
        }
        for reason in &reasons {
            if reason.contains(" -> ") {
                // A static chain: changed file, then each file that imports the previous one, ending at the test.
                let hops: Vec<&str> = reason.split(" -> ").collect();
                for w in hops.windows(2) {
                    let synthetic = every_file.contains(&(w[0].to_string(), w[1].to_string()));
                    push(w[0], w[1], edge_label(if synthetic { "depends_on_all" } else { edge_kind(reason) }), &mut edges);
                }
            } else {
                // A recorded or rule reason: the changed files it names, or all of them when it names none.
                let named: Vec<String> = files.iter().filter(|f| reason.contains(f.as_str())).cloned().collect();
                let sources = if named.is_empty() { files.clone() } else { named };
                for s in sources {
                    push(&s, &test, edge_label(edge_kind(reason)), &mut edges);
                }
            }
        }
        targets.insert(test);
    }

    // Every node the full graph would show, in first-seen order; a test with no edges (its own change) is drawn alone.
    let mut all: Vec<String> = Vec::new();
    let mut in_all = BTreeSet::new();
    for (a, b, _) in &edges {
        for n in [a, b] {
            if in_all.insert(n.clone()) {
                all.push(n.clone());
            }
        }
    }
    if all.is_empty() {
        all = targets.iter().cloned().collect();
    }
    let total = all.len();
    let (nodes, kept, truncated) = if total <= MAX_NODES {
        (all, edges, None)
    } else {
        // Edges in the order the selection gave them, so the cut keeps whole chains from the start.
        let mut nodes: Vec<String> = Vec::new();
        let mut have: BTreeSet<String> = BTreeSet::new();
        let mut kept = Vec::new();
        for (a, b, label) in edges {
            let fresh: Vec<String> = [&a, &b].into_iter().filter(|n| !have.contains(n.as_str())).cloned().collect();
            if nodes.len() + fresh.len() <= MAX_NODES {
                for n in fresh {
                    have.insert(n.clone());
                    nodes.push(n);
                }
                kept.push((a, b, label));
            }
        }
        (nodes, kept, Some(total))
    };
    Ok(Drawing { nodes, edges: kept, changed, targets, truncated })
}

fn is_target(d: &Drawing, n: &str) -> bool {
    d.targets.contains(n)
}

fn is_changed(d: &Drawing, n: &str) -> bool {
    d.changed.contains(n) && !is_target(d, n)
}

/// A DOT double-quoted string.
fn dq(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn dot(d: &Drawing) -> String {
    let mut s = String::from("digraph trimtest {\n  rankdir=LR;\n  node [shape=box];\n");
    if let Some(total) = d.truncated {
        s += &format!("  label={};\n  labelloc=t;\n", dq(&format!("showing {} of {total} nodes (truncated)", d.nodes.len())));
    }
    for n in &d.nodes {
        let attrs = if is_target(d, n) {
            format!(" [style=\"bold,filled\", fillcolor=\"{TARGET_FILL}\"]")
        } else if is_changed(d, n) {
            format!(" [style=filled, fillcolor=\"{CHANGED_FILL}\"]")
        } else {
            String::new()
        };
        s += &format!("  {}{attrs};\n", dq(n));
    }
    for (a, b, label) in &d.edges {
        s += &format!("  {} -> {} [label={}];\n", dq(a), dq(b), dq(label));
    }
    s += "}\n";
    s
}

/// Mermaid labels are in double quotes, which Mermaid spells `#quot;` inside them.
fn mm_label(s: &str) -> String {
    s.replace('"', "#quot;")
}

fn mermaid(d: &Drawing) -> String {
    let index: BTreeMap<&str, usize> = d.nodes.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
    let mut s = String::from("flowchart LR\n");
    if let Some(total) = d.truncated {
        s += &format!("  %% truncated: showing {} of {total} nodes\n", d.nodes.len());
    }
    let mut used_changed = false;
    let mut used_target = false;
    for (i, n) in d.nodes.iter().enumerate() {
        let class = if is_target(d, n) {
            used_target = true;
            ":::target"
        } else if is_changed(d, n) {
            used_changed = true;
            ":::changed"
        } else {
            ""
        };
        s += &format!("  n{i}[\"{}\"]{class}\n", mm_label(n));
    }
    for (a, b, label) in &d.edges {
        s += &format!("  n{} -->|{}| n{}\n", index[a.as_str()], label, index[b.as_str()]);
    }
    if used_changed {
        s += &format!("  classDef changed fill:{CHANGED_FILL}\n");
    }
    if used_target {
        s += &format!("  classDef target fill:{TARGET_FILL}\n");
    }
    s
}

/// Escape text for HTML and SVG.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

const NODE_W: f64 = 230.0;
const NODE_H: f64 = 36.0;
const COL: f64 = 290.0;
const ROW: f64 = 58.0;
const PAD: f64 = 24.0;
/// Labels longer than this are shortened on the drawing; the full path is in the node's tooltip.
const LABEL_CHARS: usize = 34;

/// A layered left-to-right layout: each node sits one column after the deepest node that leads to it.
fn html(d: &Drawing, target: &str) -> String {
    let n = d.nodes.len();
    let index: BTreeMap<&str, usize> = d.nodes.iter().enumerate().map(|(i, x)| (x.as_str(), i)).collect();
    // Longest path from a source. A bounded number of passes, so a cycle in the edges cannot loop forever.
    let mut layer = vec![0usize; n];
    for _ in 0..n {
        let mut moved = false;
        for (a, b, _) in &d.edges {
            let (i, j) = (index[a.as_str()], index[b.as_str()]);
            if layer[j] < layer[i] + 1 {
                layer[j] = layer[i] + 1;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
    let columns = layer.iter().copied().max().map_or(1, |m| m + 1);
    let mut rows_in = vec![0usize; columns];
    let mut pos = vec![(0.0f64, 0.0f64); n];
    for i in 0..n {
        let r = rows_in[layer[i]];
        rows_in[layer[i]] += 1;
        pos[i] = (PAD + layer[i] as f64 * COL, PAD + r as f64 * ROW);
    }
    let width = PAD * 2.0 + columns as f64 * COL;
    let height = PAD * 2.0 + (rows_in.iter().copied().max().unwrap_or(1).max(1) as f64) * ROW;

    let mut svg = format!("<svg width=\"{width:.0}\" height=\"{height:.0}\" viewBox=\"0 0 {width:.0} {height:.0}\">\n");
    svg += "<defs><marker id=\"arrow\" markerWidth=\"8\" markerHeight=\"8\" refX=\"8\" refY=\"4\" orient=\"auto\"><path d=\"M0,0 L8,4 L0,8 z\" fill=\"#64748b\"/></marker></defs>\n";
    for (a, b, label) in &d.edges {
        let (x1, y1) = (pos[index[a.as_str()]].0 + NODE_W, pos[index[a.as_str()]].1 + NODE_H / 2.0);
        let (x2, y2) = (pos[index[b.as_str()]].0, pos[index[b.as_str()]].1 + NODE_H / 2.0);
        let mx = (x1 + x2) / 2.0;
        svg += &format!("<path d=\"M{x1:.1},{y1:.1} C{mx:.1},{y1:.1} {mx:.1},{y2:.1} {x2:.1},{y2:.1}\" marker-end=\"url(#arrow)\"/>\n");
        svg += &format!("<text class=\"e\" x=\"{mx:.1}\" y=\"{:.1}\">{}</text>\n", (y1 + y2) / 2.0 - 4.0, esc(label));
    }
    for (i, node) in d.nodes.iter().enumerate() {
        let (x, y) = pos[i];
        let class = if is_target(d, node) {
            "target"
        } else if is_changed(d, node) {
            "changed"
        } else {
            ""
        };
        let short: String = if node.chars().count() > LABEL_CHARS { node.chars().take(LABEL_CHARS - 1).chain(std::iter::once('…')).collect() } else { node.clone() };
        svg += &format!(
            "<g><title>{}</title><rect class=\"n {class}\" x=\"{x:.1}\" y=\"{y:.1}\" width=\"{NODE_W:.0}\" height=\"{NODE_H:.0}\" rx=\"6\"/><text x=\"{:.1}\" y=\"{:.1}\">{}</text></g>\n",
            esc(node),
            x + 10.0,
            y + 22.0,
            esc(&short)
        );
    }
    svg += "</svg>\n";

    let note = match d.truncated {
        Some(total) => format!("<p class=\"warn\">Showing {} of {total} nodes; the rest are left out.</p>\n", d.nodes.len()),
        None => String::new(),
    };
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>trimtest explain {t}</title>\n\
<style>\nbody{{font-family:system-ui,sans-serif;margin:16px;color:#0f172a}}\nsvg{{max-width:100%;height:auto}}\n\
text{{font:12px system-ui,sans-serif;fill:#0f172a}}\n.e{{font-size:11px;fill:#475569}}\n\
path{{fill:none;stroke:#64748b;stroke-width:1.5}}\n.n{{fill:#f8fafc;stroke:#64748b}}\n.changed{{fill:{CHANGED_FILL}}}\n\
.target{{fill:{TARGET_FILL};stroke:#166534;stroke-width:2}}\n.warn{{color:#92400e}}\n</style>\n</head>\n<body>\n\
<h1>Why {t} was selected</h1>\n\
<p>{n} nodes, {e} edges. Changed files are yellow, the selected test is green. Each edge is a reason the selection recorded.</p>\n\
{note}{svg}</body>\n</html>\n",
        t = esc(target),
        n = n,
        e = d.edges.len(),
    )
}
