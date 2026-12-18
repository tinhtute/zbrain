//! The graph page. The server writes every node as an article with links to
//! the nodes it is related to; without a script that list is the page. The
//! pinned script draws those same articles and links as a graph, so a line on
//! the canvas is always a relation in the verified claims.

use std::fmt::Write as _;

use super::data::{graph, Edge, Graph, Node, Relation};
use super::escape_html as esc;
use super::page::{
    count, date, head, icon, markdown, summary, switcher, tier_name, Section, View, BRAND,
};
use super::{GRAPH_SCRIPT, GRAPH_SCRIPT_HASH};

pub(super) fn page(view: &View) -> String {
    let graph = graph(view.library);
    let workspace = esc(&view.library.workspace);
    let base = view.base();
    let total = graph.nodes.len();
    let mut out = head(&format!("Graph of {}", view.library.workspace), "graph.css").replace(
        "</head>\n",
        &format!(
            "<script src=\"/{GRAPH_SCRIPT}\" integrity=\"{}\" defer></script>\n</head>\n",
            *GRAPH_SCRIPT_HASH
        ),
    );
    let mut left_out = String::new();
    if graph.omitted > 0 {
        let _ = writeln!(
            left_out,
            "<p>{} left out to keep the graph readable.</p>",
            count(graph.omitted, "claim is", "claims are")
        );
    }
    if view.library.rejected > 0 {
        let _ = writeln!(
            left_out,
            "<p>{} failed verification and cannot be drawn. Run <code>zbrain doctor</code> to see why.</p>",
            count(view.library.rejected, "file", "files")
        );
    }
    // The workspace switcher and the section tabs stay on top of the canvas,
    // so the graph is one tab of the library and not a page apart.
    let bar = format!(
        "<div id=\"bar\">\n{BRAND}\n{}{}</div>\n",
        switcher(view.viewer, Some(&view.library.workspace), "graph"),
        view.tabs(Section::Graph),
    );
    let _ = write!(
        out,
        "<body>\n{bar}<canvas id=\"canvas\" aria-hidden=\"true\"></canvas>\n<div id=\"intro\" aria-hidden=\"true\"><p>{workspace}</p></div>\n<header>\n<h1>Graph of {workspace}</h1>\n<p>{} and {} from approved claims. <a href=\"{base}/\">Back to the library</a></p>\n{}</header>\n",
        count(total, "item", "items"),
        count(graph.edges.len(), "relation", "relations"),
        left_out,
    );
    if total == 0 {
        let _ = write!(
            out,
            "<p id=\"empty\">There is no approved claim to draw. The graph grows from approved claims and the sources they cite.</p>\n<p id=\"home\"><a href=\"{base}/\">zbrain</a></p>\n</body>\n</html>\n"
        );
        return out;
    }
    out.push_str("<ol id=\"nodes\">\n");
    for at in 0..total {
        out.push_str(&node(view, &graph, at));
    }
    let _ = write!(
        out,
        "</ol>\n<div id=\"chrome\" hidden>\n<form id=\"find\" role=\"search\"><button type=\"button\" id=\"find-open\" aria-label=\"Search the graph\" aria-expanded=\"false\">{}</button><label class=\"sr\" for=\"term\">Search the graph</label><input id=\"term\" type=\"search\" placeholder=\"Search the graph\" autocomplete=\"off\" spellcheck=\"false\" tabindex=\"-1\"><output id=\"found\" for=\"term\"></output></form>\n<nav id=\"history\" aria-label=\"Graph history\"><button type=\"button\" id=\"go-back\" aria-label=\"Back\" title=\"Back\" disabled>{}</button><button type=\"button\" id=\"go-forward\" aria-label=\"Forward\" title=\"Forward\" disabled>{}</button></nav>\n<button type=\"button\" id=\"info-open\" aria-label=\"About this graph\" aria-expanded=\"false\" aria-controls=\"info\">{}</button>\n<div id=\"info\" hidden>\n<h2>About this graph</h2>\n<p>Every disc is an approved claim, or a source that one cites. Every line is recorded in a claim: nothing is guessed from similar words.</p>\n{left_out}<ul><li class=\"k-claim\">Claim</li><li class=\"k-source\">Source</li><li class=\"k-line\">Rests on, or cites</li><li class=\"k-conflict\">Conflict</li></ul>\n<dl><div><dt>Drag, scroll</dt><dd>Turn, zoom</dd></div><div><dt>← →</dt><dd>Previous, next</dd></div><div><dt>Back, Forward</dt><dd>Earlier view, with its angle and zoom</dd></div><div><dt>/</dt><dd>Search</dd></div><div><dt>Esc</dt><dd>Close</dd></div></dl>\n</div>\n<p id=\"home\"><a href=\"{base}/\"><b>zbrain</b> {workspace}</a></p>\n<button type=\"button\" id=\"as-list\" aria-label=\"Show as a list\" aria-pressed=\"false\">{}</button>\n<button type=\"button\" id=\"pause\" aria-label=\"Pause motion\" aria-pressed=\"false\">{}</button>\n<nav id=\"pager\" aria-label=\"Graph items\" hidden><button type=\"button\" id=\"prev\">{}<span>Prev<b></b></span></button><button type=\"button\" id=\"next\"><span>Next<b></b></span>{}</button></nav>\n<button type=\"button\" id=\"close\" aria-label=\"Close\" hidden>{}</button>\n</div>\n</body>\n</html>\n",
        icon("search"),
        icon("back"),
        icon("next"),
        icon("info"),
        icon("list"),
        icon("pause"),
        icon("back"),
        icon("next"),
        icon("close"),
    );
    out
}

fn node(view: &View, graph: &Graph, at: usize) -> String {
    let node = &graph.nodes[at];
    let id = esc(node.id());
    let (kind, section) = match node {
        Node::Claim(claim) => ("claim", tier_name(&claim.tier)),
        Node::Evidence(_) => ("source", "Sources".to_string()),
    };
    let mut out = format!(
        "<li id=\"{id}\" data-kind=\"{kind}\"><article>\n<p class=\"where\"><span>{}</span><b>{}<i> / {}</i></b></p>\n<h2 tabindex=\"-1\">{}</h2>\n",
        esc(&section),
        at + 1,
        graph.nodes.len(),
        esc(node.title()),
    );
    match node {
        Node::Claim(claim) => {
            let lead = summary(claim);
            let _ = write!(
                out,
                "<p class=\"lead\">{}</p>\n<h3>Full claim</h3>\n<div class=\"prose\">\n{}</div>\n",
                esc(&lead),
                markdown(&claim.body, &claim.title),
            );
            let _ = writeln!(
                out,
                "<h3>Approved</h3>\n<p>{} by {}</p>",
                date(&claim.verified_at),
                esc(&claim.verified_by),
            );
        }
        Node::Evidence(source) => {
            let _ = writeln!(out, "<p class=\"lead origin\">{}</p>", esc(&source.title));
        }
    }
    for (title, relation, outgoing) in [
        ("Conflicts with", Relation::Conflicts, None),
        ("Rests on", Relation::Supports, Some(false)),
        ("Supports", Relation::Supports, Some(true)),
        ("Cites", Relation::Cites, Some(true)),
        ("Cited by", Relation::Cites, Some(false)),
    ] {
        out.push_str(&links(graph, at, title, relation, outgoing));
    }
    let (path, label) = match node {
        Node::Claim(_) => ("claim", "Read in the library"),
        Node::Evidence(_) => ("evidence", "Open the captured text"),
    };
    let _ = writeln!(
        out,
        "<p class=\"open\"><a href=\"{}/{path}/{id}\">{label}</a></p>\n</article></li>",
        view.base()
    );
    out
}

/// One group of related nodes. `outgoing` picks the direction; `None` takes
/// both ends, for a relation without one.
fn links(
    graph: &Graph,
    at: usize,
    title: &str,
    relation: Relation,
    outgoing: Option<bool>,
) -> String {
    let other = |edge: &Edge| match outgoing {
        Some(true) => (edge.from == at).then_some(edge.to),
        Some(false) => (edge.to == at).then_some(edge.from),
        None if edge.from == at => Some(edge.to),
        None => (edge.to == at).then_some(edge.from),
    };
    let found: Vec<usize> = graph
        .edges
        .iter()
        .filter(|edge| edge.relation == relation)
        .filter_map(other)
        .collect();
    if found.is_empty() {
        return String::new();
    }
    let name = match relation {
        Relation::Supports => "supports",
        Relation::Cites => "cites",
        Relation::Conflicts => "conflicts",
    };
    let mut out = format!("<h3>{title}</h3>\n<p class=\"chips\">");
    for at in found {
        let node = &graph.nodes[at];
        let _ = write!(
            out,
            "<a href=\"#{}\" data-relation=\"{name}\">{}</a> ",
            esc(node.id()),
            esc(node.title()),
        );
    }
    out.push_str("</p>\n");
    out
}
