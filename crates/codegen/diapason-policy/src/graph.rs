//! Versioned, content-free syntax evidence. All nodes are potentially reachable
//! and opaque. Adjacency denotes source structure, never proof of execution.
use brush_parser::ast::{Command, CompoundCommand, CompoundList, PipelineOperator, Program, SourceLocation};
use serde::{Deserialize, Serialize};

pub(super) const MAX_BYTES: u64 = 1024 * 1024;
const MAX_DEPTH: usize = 16;
const MAX_NODES: usize = 10_000;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Graph {
    schema_version: u8,
    source_bytes: usize,
    nodes: Vec<Node>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Node {
    id: u32,
    parent: Option<u32>,
    kind: Kind,
    span: Option<Span>,
    incoming: Option<Edge>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Simple,
    Compound,
    Function,
    Unresolved,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Span {
    document: u8,
    start: usize,
    end: usize,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Edge {
    Contains,
    Sequence,
    And,
    Or,
    Pipe,
}

impl Graph {
    pub(super) fn from_program(program: &Program, source: &str) -> Option<Self> {
        let mut graph = Graph {
            schema_version: 2,
            source_bytes: source.len(),
            nodes: vec![],
        };
        for list in &program.complete_commands {
            graph.list(list, None, source, 0)?;
        }
        if graph.nodes.is_empty() {
            graph.nodes.push(Node {
                id: 1,
                parent: None,
                kind: Kind::Unresolved,
                span: None,
                incoming: None,
            });
        }
        Some(graph)
    }

    fn list(&mut self, list: &CompoundList, parent: Option<u32>, source: &str, depth: usize) -> Option<()> {
        for item in &list.0 {
            for (index, (operator, pipeline)) in (&item.0).into_iter().enumerate() {
                let mut edge = match (index, operator) {
                    (0, _) if parent.is_some() => Edge::Contains,
                    (0, _) => Edge::Sequence,
                    (_, PipelineOperator::And) => Edge::And,
                    (_, PipelineOperator::Or) => Edge::Or,
                };
                for command in &pipeline.seq {
                    self.push(command, parent, edge, source, depth)?;
                    edge = Edge::Pipe;
                }
            }
        }
        Some(())
    }

    fn push(&mut self, command: &Command, parent: Option<u32>, edge: Edge, source: &str, depth: usize) -> Option<()> {
        if depth > MAX_DEPTH || self.nodes.len() >= MAX_NODES {
            return None;
        }
        let kind = match command {
            Command::Simple(_) => Kind::Simple,
            Command::Compound(..) => Kind::Compound,
            Command::Function(_) => Kind::Function,
        };
        let span = command.location().and_then(|location| {
            let start = location.start.byte_offset;
            let end = location.end.byte_offset;
            source
                .get(start..end)
                .filter(|slice| !slice.is_empty())
                .map(|_| Span { document: 1, start, end })
        });
        let id = u32::try_from(self.nodes.len() + 1).ok()?;
        self.nodes.push(Node {
            id,
            parent,
            kind,
            span,
            incoming: (!self.nodes.is_empty()).then_some(edge),
        });
        let compound = match command {
            Command::Simple(_) => return Some(()),
            Command::Compound(compound, _) => compound,
            Command::Function(function) => &function.body.0,
        };
        self.children(compound, id, source, depth + 1)
    }

    /// Visit all syntactic alternatives once. This neither executes a body
    /// nor claims that a definition is invoked or that any branch is taken.
    fn children(&mut self, command: &CompoundCommand, id: u32, source: &str, depth: usize) -> Option<()> {
        let parent = Some(id);
        match command {
            CompoundCommand::Arithmetic(_) | CompoundCommand::ExtendedTest(_) => {}
            CompoundCommand::BraceGroup(group) => self.list(&group.list, parent, source, depth)?,
            CompoundCommand::Subshell(shell) => self.list(&shell.list, parent, source, depth)?,
            CompoundCommand::ForClause(clause) => self.list(&clause.body.list, parent, source, depth)?,
            CompoundCommand::ArithmeticForClause(clause) => self.list(&clause.body.list, parent, source, depth)?,
            CompoundCommand::Coprocess(process) => self.push(&process.body, parent, Edge::Contains, source, depth)?,
            CompoundCommand::CaseClause(clause) => {
                for branch in &clause.cases {
                    if let Some(body) = &branch.cmd {
                        self.list(body, parent, source, depth)?;
                    }
                }
            }
            CompoundCommand::WhileClause(clause) | CompoundCommand::UntilClause(clause) => {
                self.list(&clause.0, parent, source, depth)?;
                self.list(&clause.1.list, parent, source, depth)?;
            }
            CompoundCommand::IfClause(clause) => {
                self.list(&clause.condition, parent, source, depth)?;
                self.list(&clause.then, parent, source, depth)?;
                for branch in clause.elses.iter().flatten() {
                    if let Some(condition) = &branch.condition {
                        self.list(condition, parent, source, depth)?;
                    }
                    self.list(&branch.body, parent, source, depth)?;
                }
            }
        }
        Some(())
    }

    pub(super) fn ids(&self) -> Option<Vec<u32>> {
        if self.schema_version != 2 || self.source_bytes > 256 * 1024 || !(1..=MAX_NODES).contains(&self.nodes.len()) {
            return None;
        }
        let mut ancestors = Vec::with_capacity(MAX_DEPTH + 1);
        self.nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                while ancestors.last().copied() != node.parent {
                    let _ = ancestors.pop()?;
                }
                let depth = ancestors.len();
                let valid_edge = match node.incoming {
                    None => node.parent.is_none(),
                    Some(Edge::Contains) => node.parent.is_some(),
                    Some(Edge::Sequence) => node.parent.is_none(),
                    Some(Edge::And | Edge::Or | Edge::Pipe) => {
                        index > 0 && node.parent.is_none_or(|id| id as usize != index)
                    }
                };
                if matches!(node.kind, Kind::Compound | Kind::Function) {
                    ancestors.push(node.id);
                }
                let valid = depth <= MAX_DEPTH
                    && valid_edge
                    && node.id as usize == index + 1
                    && node.incoming.is_some() == (index != 0)
                    && node.span.as_ref().is_none_or(|span| {
                        span.document == 1 && span.start < span.end && span.end <= self.source_bytes
                    });
                valid.then_some(node.id)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brush_parser::{Parser, ParserOptions};
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn nested_lists_visit_every_sibling_once(widths in prop::collection::vec(1usize..6, 1..9)) {
            let mut source = String::new();
            let mut expected = Vec::new();
            let mut parent = None;
            for width in &widths {
                source.push_str(&"a; ".repeat(*width));
                expected.extend(std::iter::repeat_n(parent, *width));
                source.push_str("{ ");
                expected.push(parent);
                parent = Some(u32::try_from(expected.len()).unwrap());
            }
            source.push('b');
            expected.push(parent);
            source.push_str(&"; }".repeat(widths.len()));
            let mut parser = Parser::new(source.as_bytes(), &ParserOptions::default());
            let program = parser.parse_program().unwrap();
            let graph = Graph::from_program(&program, &source).unwrap();
            prop_assert_eq!(graph.ids().unwrap().len(), expected.len());
            prop_assert_eq!(graph.nodes.iter().map(|node| node.parent).collect::<Vec<_>>(), expected);
        }
    }
}
