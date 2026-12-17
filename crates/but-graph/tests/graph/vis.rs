//! Tests for visualizing the graph data structure.

use std::str::FromStr;

use but_graph::{Commit, CommitFlags, Graph, Segment};

use gix::ObjectId;

use crate::support::graph_dag;

#[test]
fn detached_head() {
    let mut graph = Graph::default();
    graph.insert_segment_set_entrypoint(Segment {
        commits: vec![commit(id("a"), None, CommitFlags::empty())],
        ..Default::default()
    });
    snapbox::assert_data_eq!(graph_dag(&graph), snapbox::str!["●  👉🏁🟣aaaaaaa"]);
}

fn id(hex: &str) -> ObjectId {
    let hash_len = gix::hash::Kind::Sha1.len_in_hex();
    if hex.len() != hash_len {
        ObjectId::from_str(
            &std::iter::repeat_n(hex, hash_len / hex.len())
                .collect::<Vec<_>>()
                .join(""),
        )
    } else {
        ObjectId::from_str(hex)
    }
    .unwrap()
}

fn commit(
    id: ObjectId,
    parent_ids: impl IntoIterator<Item = ObjectId>,
    flags: CommitFlags,
) -> Commit {
    Commit {
        id,
        parent_ids: parent_ids.into_iter().collect(),
        refs: Vec::new(),
        flags,
    }
}

#[test]
fn unborn_head() {
    snapbox::assert_data_eq!(graph_dag(&Graph::default()), snapbox::str!["<UNBORN>"]);
}
