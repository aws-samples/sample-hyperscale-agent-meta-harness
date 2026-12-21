//! The operations of the DynamoDB stand-in: GetItem, PutItem, UpdateItem, Query, BatchWriteItem and TransactWriteItems.

use super::expr::{eval_condition, eval_update, get_path};
use super::{Item, Table, error, key_of, s_of};
use serde_json::{Map, Value, json};

const MAX_ITEM_BYTES: usize = 400 * 1024;
const MAX_TRANSACT_ACTIONS: usize = 100;
const MAX_TRANSACT_BYTES: usize = 4 * 1024 * 1024;

fn obj(v: Option<&Value>) -> Map<String, Value> {
    v.and_then(Value::as_object).cloned().unwrap_or_default()
}

/// The bytes of an attribute value as the developer guide counts them.
fn value_bytes(v: &Value) -> usize {
    let Some((t, x)) = v.as_object().and_then(|m| m.iter().next()) else {
        return 0;
    };
    match t.as_str() {
        "S" => x.as_str().map_or(0, str::len),
        "N" => {
            let digits: String = x
                .as_str()
                .unwrap_or_default()
                .chars()
                .filter(char::is_ascii_digit)
                .collect();
            digits
                .trim_start_matches('0')
                .trim_end_matches('0')
                .len()
                .max(1)
                .div_ceil(2)
                + 1
        }
        "BOOL" | "NULL" => 1,
        "L" => {
            3 + x
                .as_array()
                .map_or(0, |l| l.iter().map(|e| value_bytes(e) + 1).sum())
        }
        "M" => {
            3 + x.as_object().map_or(0, |m| {
                m.iter().map(|(k, e)| k.len() + value_bytes(e) + 1).sum()
            })
        }
        "SS" => x.as_array().map_or(0, |l| {
            l.iter().map(|e| e.as_str().map_or(0, str::len)).sum()
        }),
        _ => x.to_string().len(),
    }
}

pub fn item_bytes(item: &Item) -> usize {
    item.iter().map(|(k, v)| k.len() + value_bytes(v)).sum()
}

fn project(item: &Item, b: &Value) -> Item {
    let Some(p) = b.get("ProjectionExpression").and_then(Value::as_str) else {
        return item.clone();
    };
    let names = obj(b.get("ExpressionAttributeNames"));
    p.split(',')
        .map(str::trim)
        .filter_map(|n| {
            let name = if let Some(alias) = n.strip_prefix('#') {
                names.get(&format!("#{alias}"))?.as_str()?.to_string()
            } else {
                n.to_string()
            };
            item.get(&name).map(|v| (name, v.clone()))
        })
        .collect()
}

/// The key of one item: (PK, SK).
type Key = (String, String);

enum Write {
    Put(Item),
    Update(Item),
    Delete,
    Check,
}

impl Table {
    pub fn apply(&mut self, op: &str, b: &Value) -> (u16, Value) {
        match op {
            "GetItem" => {
                let key = key_of(&obj(b.get("Key")));
                match self.items.get(&key) {
                    Some(i) => (200, json!({"Item": project(i, b)})),
                    None => (200, json!({})),
                }
            }
            "PutItem" | "UpdateItem" | "DeleteItem" => {
                let action = match op {
                    "PutItem" => "Put",
                    "UpdateItem" => "Update",
                    _ => "Delete",
                };
                match self.plan(action, b) {
                    Ok(Some((key, w))) => {
                        let old = self.items.get(&key).cloned();
                        self.commit(key.clone(), w);
                        let out = match b.get("ReturnValues").and_then(Value::as_str) {
                            Some("ALL_OLD" | "UPDATED_OLD") => {
                                old.map_or(json!({}), |o| json!({"Attributes": o}))
                            }
                            Some("ALL_NEW" | "UPDATED_NEW") => {
                                json!({"Attributes": self.items.get(&key)})
                            }
                            _ => json!({}),
                        };
                        (200, out)
                    }
                    Ok(None) => error(
                        "ConditionalCheckFailedException",
                        "The conditional request failed",
                    ),
                    Err(e) => error("ValidationException", &e),
                }
            }
            "BatchWriteItem" => {
                let req = obj(b.get("RequestItems"));
                for (_, writes) in req {
                    for w in writes.as_array().cloned().unwrap_or_default() {
                        if let Some(item) = w
                            .get("PutRequest")
                            .and_then(|p| p.get("Item"))
                            .and_then(Value::as_object)
                        {
                            self.items.insert(key_of(item), item.clone());
                        }
                    }
                }
                (200, json!({"UnprocessedItems": {}}))
            }
            "Query" => self.query(b),
            "TransactWriteItems" => self.transact(b),
            other => error(
                "UnknownOperationException",
                &format!("the stand-in does not serve {other}"),
            ),
        }
    }

    /// The write of one action, or `None` when its condition fails.
    fn plan(&self, action: &str, b: &Value) -> Result<Option<(Key, Write)>, String> {
        let names = obj(b.get("ExpressionAttributeNames"));
        let values = obj(b.get("ExpressionAttributeValues"));
        let key = if action == "Put" {
            key_of(&obj(b.get("Item")))
        } else {
            key_of(&obj(b.get("Key")))
        };
        if key.0.is_empty() || key.1.is_empty() {
            return Err(
                "One or more parameter values were invalid: Missing the key PK or SK in the item"
                    .into(),
            );
        }
        let current = self.items.get(&key).cloned().unwrap_or_default();
        if let Some(c) = b.get("ConditionExpression").and_then(Value::as_str)
            && !eval_condition(c, &current, &names, &values)?
        {
            return Ok(None);
        }
        let w = match action {
            "Put" => Write::Put(obj(b.get("Item"))),
            "Update" => {
                let mut next = current.clone();
                if next.is_empty() {
                    next.insert("PK".into(), json!({"S": key.0}));
                    next.insert("SK".into(), json!({"S": key.1}));
                }
                let u = b
                    .get("UpdateExpression")
                    .and_then(Value::as_str)
                    .ok_or("UpdateExpression is required")?;
                eval_update(u, &mut next, &names, &values)?;
                Write::Update(next)
            }
            "Delete" => Write::Delete,
            _ => Write::Check,
        };
        if let Write::Put(i) | Write::Update(i) = &w
            && super::table::item_bytes(i) > MAX_ITEM_BYTES
        {
            return Err("Item size has exceeded the maximum allowed size".into());
        }
        Ok(Some((key, w)))
    }

    fn commit(&mut self, key: (String, String), w: Write) {
        match w {
            Write::Put(i) | Write::Update(i) => {
                self.items.insert(key, i);
            }
            Write::Delete => {
                self.items.remove(&key);
            }
            Write::Check => {}
        }
    }

    fn transact(&mut self, b: &Value) -> (u16, Value) {
        let actions = b
            .get("TransactItems")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if actions.is_empty() || actions.len() > MAX_TRANSACT_ACTIONS {
            return error(
                "ValidationException",
                &format!(
                    "1 validation error detected: Value at 'transactItems' failed to satisfy constraint: Member must have length less than or equal to 100 (got {})",
                    actions.len()
                ),
            );
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut bytes = 0usize;
        let mut planned = Vec::new();
        let mut reasons = Vec::new();
        let mut failed = false;
        for a in &actions {
            let Some((kind, body)) = a.as_object().and_then(|m| m.iter().next()) else {
                return error("ValidationException", "a TransactWriteItem holds no action");
            };
            let key = if kind == "Put" {
                key_of(&obj(body.get("Item")))
            } else {
                key_of(&obj(body.get("Key")))
            };
            if !seen.insert(key.clone()) {
                return error(
                    "ValidationException",
                    "Transaction request cannot include multiple operations on one item",
                );
            }
            match self.plan(kind, body) {
                Ok(Some((key, w))) => {
                    if let Write::Put(i) | Write::Update(i) = &w {
                        bytes += item_bytes(i);
                    }
                    planned.push((key, w));
                    reasons.push(json!({"Code": "None"}));
                }
                Ok(None) => {
                    failed = true;
                    reasons.push(json!({"Code": "ConditionalCheckFailed", "Message": "The conditional request failed"}));
                }
                Err(e) => return error("ValidationException", &e),
            }
        }
        if bytes > MAX_TRANSACT_BYTES {
            return error(
                "ValidationException",
                "Transaction request aggregate size exceeds 4 MB",
            );
        }
        if failed {
            return (
                400,
                json!({"__type": "com.amazonaws.dynamodb.v20120810#TransactionCanceledException",
                       "message": "Transaction cancelled, please refer cancellation reasons for specific reasons",
                       "CancellationReasons": reasons}),
            );
        }
        for (key, w) in planned {
            self.commit(key, w);
        }
        (200, json!({}))
    }

    fn query(&self, b: &Value) -> (u16, Value) {
        let names = obj(b.get("ExpressionAttributeNames"));
        let values = obj(b.get("ExpressionAttributeValues"));
        let Some(kc) = b.get("KeyConditionExpression").and_then(Value::as_str) else {
            return error(
                "ValidationException",
                "Either the KeyConditions or KeyConditionExpression parameter must be specified",
            );
        };
        if b.get("IndexName").is_some() {
            return error("ValidationException", "the stand-in serves no index");
        }
        let limit = b.get("Limit").and_then(Value::as_u64);
        if limit == Some(0) {
            return error(
                "ValidationException",
                "1 validation error detected: Value '0' at 'limit' failed to satisfy constraint: Member must have value greater than or equal to 1",
            );
        }
        // The key condition names the partition with `PK = :pk` and at most one bound of the sort key.
        let Some(pk) = s_of(values.get(":pk")) else {
            return error(
                "ValidationException",
                "the stand-in reads key conditions on :pk only",
            );
        };
        let forward = b
            .get("ScanIndexForward")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let mut rows: Vec<(&(String, String), &Item)> =
            self.items.iter().filter(|((p, _), _)| *p == pk).collect();
        if !forward {
            rows.reverse();
        }
        let start = b
            .get("ExclusiveStartKey")
            .and_then(Value::as_object)
            .map(key_of);
        let mut out = Vec::new();
        let mut last = None;
        let mut skipping = start.is_some();
        // `Limit` is the number of items the Query evaluates (those of the key condition), not the number its filter keeps, as the API
        // reference of Query says: a page whose filter drops every item still ends at the limit and names its last key.
        let mut evaluated: u64 = 0;
        for (k, item) in rows {
            if skipping {
                if Some(k) == start.as_ref() {
                    skipping = false;
                }
                continue;
            }
            match eval_condition(kc, item, &names, &values) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(e) => return error("ValidationException", &e),
            }
            evaluated += 1;
            last = Some(k.clone());
            let kept = match b.get("FilterExpression").and_then(Value::as_str) {
                Some(f) => match eval_condition(f, item, &names, &values) {
                    Ok(keep) => keep,
                    Err(e) => return error("ValidationException", &e),
                },
                None => true,
            };
            if kept {
                out.push(project(item, b));
            }
            if limit.is_some_and(|l| evaluated >= l) {
                break;
            }
        }
        let more = limit.is_some_and(|l| evaluated >= l);
        let mut answer = json!({"Count": out.len(), "ScannedCount": evaluated, "Items": out});
        if more && let Some((p, s)) = last {
            answer["LastEvaluatedKey"] = json!({"PK": {"S": p}, "SK": {"S": s}});
        }
        let _ = get_path;
        (200, answer)
    }
}
