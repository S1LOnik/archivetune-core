use at_proto::ConnectTrack;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpId {
    pub lamport: u64,
    pub peer_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum QueueOp {
    Insert {
        #[serde(rename = "opId")]
        op_id: OpId,
        #[serde(rename = "itemId")]
        item_id: String,
        #[serde(rename = "afterItemId")]
        after_item_id: Option<String>,
        track: ConnectTrack,
    },
    Move {
        #[serde(rename = "opId")]
        op_id: OpId,
        #[serde(rename = "itemId")]
        item_id: String,
        #[serde(rename = "afterItemId")]
        after_item_id: Option<String>,
    },
    Remove {
        #[serde(rename = "opId")]
        op_id: OpId,
        #[serde(rename = "itemId")]
        item_id: String,
    },
}

impl QueueOp {
    pub fn op_id(&self) -> &OpId {
        match self {
            QueueOp::Insert { op_id, .. }
            | QueueOp::Move { op_id, .. }
            | QueueOp::Remove { op_id, .. } => op_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueItem {
    pub item_id: String,
    pub track: ConnectTrack,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(try_from = "QueueSnapshot")]
pub struct QueueCrdt {
    peer_id: String,
    lamport: u64,
    #[serde(serialize_with = "serialize_ops")]
    ops: BTreeMap<OpId, QueueOp>,
}

// JSON object keys cannot represent structured OpIds. Each op already carries its ID.
fn serialize_ops<S: serde::Serializer>(
    ops: &BTreeMap<OpId, QueueOp>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(ops.values())
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredOps {
    List(Vec<QueueOp>),
    Legacy(BTreeMap<OpId, QueueOp>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueSnapshot {
    peer_id: String,
    lamport: u64,
    ops: StoredOps,
}

impl TryFrom<QueueSnapshot> for QueueCrdt {
    type Error = &'static str;
    fn try_from(snapshot: QueueSnapshot) -> Result<Self, Self::Error> {
        let mut queue = Self::new(snapshot.peer_id);
        let ops = match snapshot.ops {
            StoredOps::List(ops) => ops,
            StoredOps::Legacy(map) => map.into_values().collect(),
        };
        for op in ops {
            if !queue.apply(op) {
                return Err("duplicate or invalid queue operation");
            }
        }
        if snapshot.lamport > queue.lamport {
            return Err("queue clock exceeds operation history");
        }
        Ok(queue)
    }
}

impl QueueCrdt {
    pub fn new(peer_id: impl Into<String>) -> Self {
        Self {
            peer_id: peer_id.into(),
            lamport: 0,
            ops: BTreeMap::new(),
        }
    }

    pub fn peer_id(&self) -> &str {
        &self.peer_id
    }

    pub fn lamport(&self) -> u64 {
        self.lamport
    }

    pub fn op_count(&self) -> usize {
        self.ops.len()
    }

    pub fn all_ops(&self) -> Vec<QueueOp> {
        self.ops.values().cloned().collect()
    }

    fn next_op_id(&mut self) -> OpId {
        self.lamport = self.lamport.saturating_add(1);
        OpId {
            lamport: self.lamport,
            peer_id: self.peer_id.clone(),
        }
    }

    pub fn local_insert(
        &mut self,
        item_id: impl Into<String>,
        after_item_id: Option<String>,
        track: ConnectTrack,
    ) -> QueueOp {
        let op = QueueOp::Insert {
            op_id: self.next_op_id(),
            item_id: item_id.into(),
            after_item_id,
            track,
        };
        self.apply(op.clone());
        op
    }

    pub fn local_move(
        &mut self,
        item_id: impl Into<String>,
        after_item_id: Option<String>,
    ) -> QueueOp {
        let op = QueueOp::Move {
            op_id: self.next_op_id(),
            item_id: item_id.into(),
            after_item_id,
        };
        self.apply(op.clone());
        op
    }

    pub fn local_remove(&mut self, item_id: impl Into<String>) -> QueueOp {
        let op = QueueOp::Remove {
            op_id: self.next_op_id(),
            item_id: item_id.into(),
        };
        self.apply(op.clone());
        op
    }

    /// Idempotently applies an operation. Returns `true` if the operation was new.
    pub fn apply(&mut self, op: QueueOp) -> bool {
        if self.ops.contains_key(op.op_id()) {
            return false;
        }
        let op_id = op.op_id().clone();
        let stamp = op_id.lamport;
        self.ops.insert(op_id, op);
        // Keep the upper half of the clock for sequential increments. Buffer
        // out-of-order stamps there until their predecessors arrive, so a
        // single remote jump cannot exhaust the local counter.
        const MAX_JUMP_TARGET: u64 = i64::MAX as u64;
        if stamp <= MAX_JUMP_TARGET {
            self.lamport = self.lamport.max(stamp);
        }
        if self.lamport >= MAX_JUMP_TARGET {
            let next = OpId {
                lamport: self.lamport.saturating_add(1),
                peer_id: String::new(),
            };
            for (id, _) in self.ops.range(next..) {
                if id.lamport > self.lamport.saturating_add(1) {
                    break;
                }
                self.lamport = id.lamport;
            }
        }
        true
    }

    pub fn merge(&mut self, ops: &[QueueOp]) -> usize {
        let mut added = 0;
        for op in ops {
            if self.apply(op.clone()) {
                added += 1;
            }
        }
        added
    }

    /// Materializes the current queue deterministically in total `OpId` order.
    pub fn materialize(&self) -> Vec<QueueItem> {
        let mut order: Vec<&str> = Vec::new();
        let mut tracks: HashMap<&str, &ConnectTrack> = HashMap::new();
        let mut removed: HashSet<&str> = HashSet::new();

        for op in self.ops.values() {
            if op.op_id().lamport > self.lamport {
                break;
            }
            match op {
                QueueOp::Insert {
                    item_id,
                    after_item_id,
                    track,
                    ..
                } => {
                    let id = item_id.as_str();
                    tracks.insert(id, track);
                    removed.remove(id);
                    if after_item_id.as_ref() == Some(item_id) && order.contains(&id) {
                        continue;
                    }
                    order.retain(|existing| *existing != id);
                    insert_after(&mut order, id, after_item_id.as_deref());
                }
                QueueOp::Move {
                    item_id,
                    after_item_id,
                    ..
                } => {
                    if after_item_id.as_ref() == Some(item_id) {
                        continue;
                    }
                    let id = item_id.as_str();
                    if tracks.contains_key(id) && !removed.contains(id) {
                        order.retain(|existing| *existing != id);
                        insert_after(&mut order, id, after_item_id.as_deref());
                    }
                }
                QueueOp::Remove { item_id, .. } => {
                    let id = item_id.as_str();
                    removed.insert(id);
                    order.retain(|existing| *existing != id);
                }
            }
        }

        order
            .into_iter()
            .filter_map(|id| {
                tracks.remove(id).map(|track| QueueItem {
                    item_id: id.to_owned(),
                    track: track.clone(),
                })
            })
            .collect()
    }
}

fn insert_after<'a>(order: &mut Vec<&'a str>, item_id: &'a str, after_item_id: Option<&str>) {
    match after_item_id {
        None => order.insert(0, item_id),
        Some(anchor) => {
            if let Some(pos) = order.iter().position(|&id| id == anchor) {
                order.insert(pos + 1, item_id);
            } else {
                order.push(item_id);
            }
        }
    }
}
