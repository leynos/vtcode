//! Versioned, content-free syntax evidence. All nodes are potentially reachable
//! and opaque. Adjacency denotes source structure, never proof of execution.
use brush_parser::ast::{Command, PipelineOperator, Program, SourceLocation};
use serde::{Deserialize, Serialize};

pub(super) const MAX_BYTES: u64 = 1024 * 1024;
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
    Sequence,
    And,
    Or,
    Pipe,
}

impl Graph {
    pub(super) fn from_program(program: &Program, source: &str) -> Option<Self> {
        let mut graph = Graph {
            schema_version: 1,
            source_bytes: source.len(),
            nodes: vec![],
        };
        for list in &program.complete_commands {
            for item in &list.0 {
                for (index, (operator, pipeline)) in (&item.0).into_iter().enumerate() {
                    let mut edge = match (index, operator) {
                        (0, _) => Edge::Sequence,
                        (_, PipelineOperator::And) => Edge::And,
                        (_, PipelineOperator::Or) => Edge::Or,
                    };
                    for command in &pipeline.seq {
                        graph.push(command, edge, source)?;
                        edge = Edge::Pipe;
                    }
                }
            }
        }
        if graph.nodes.is_empty() {
            graph.nodes.push(Node {
                id: 1,
                kind: Kind::Unresolved,
                span: None,
                incoming: None,
            });
        }
        Some(graph)
    }

    fn push(&mut self, command: &Command, edge: Edge, source: &str) -> Option<()> {
        if self.nodes.len() >= MAX_NODES {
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
        self.nodes.push(Node {
            id: u32::try_from(self.nodes.len() + 1).ok()?,
            kind,
            span,
            incoming: (!self.nodes.is_empty()).then_some(edge),
        });
        Some(())
    }

    pub(super) fn ids(&self) -> Option<Vec<u32>> {
        if self.schema_version != 1 || self.source_bytes > 256 * 1024 || !(1..=MAX_NODES).contains(&self.nodes.len()) {
            return None;
        }
        self.nodes
            .iter()
            .enumerate()
            .map(|(index, node)| {
                let valid = node.id as usize == index + 1
                    && node.incoming.is_some() == (index != 0)
                    && node.span.as_ref().is_none_or(|span| {
                        span.document == 1 && span.start < span.end && span.end <= self.source_bytes
                    });
                valid.then_some(node.id)
            })
            .collect()
    }
}
