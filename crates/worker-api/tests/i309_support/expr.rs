//! The condition, key-condition and update expressions of the DynamoDB stand-in: a tokenizer and a recursive-descent reader of the grammar
//! of the developer guide's expression reference, for the forms the adapters send. An expression it cannot read, a name or value the
//! request does not define and a reserved word used without a `#name` are a ValidationException, as the service answers.

use serde_json::{Map, Value};

/// A few of DynamoDB's reserved words: the ones an event or head attribute would collide with (`BASE`, `LAST`), and words the adapters
/// always write as `#name`.
const RESERVED: [&str; 7] = ["BASE", "LAST", "STATUS", "SEQUENCE", "KEY", "NAME", "DATA"];

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Name(String),
    Val(String),
    Op(String),
}

fn tokens(text: &str) -> Result<Vec<Tok>, String> {
    let c: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let word = |i: &mut usize| {
        let start = *i;
        while *i < c.len() && (c[*i].is_ascii_alphanumeric() || c[*i] == '_') {
            *i += 1;
        }
        c[start..*i].iter().collect::<String>()
    };
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch == '#' {
            i += 1;
            out.push(Tok::Name(word(&mut i)));
        } else if ch == ':' {
            i += 1;
            out.push(Tok::Val(word(&mut i)));
        } else if ch.is_ascii_alphabetic() || ch == '_' {
            out.push(Tok::Ident(word(&mut i)));
        } else {
            let two: String = c[i..(i + 2).min(c.len())].iter().collect();
            if ["<=", ">=", "<>"].contains(&two.as_str()) {
                out.push(Tok::Op(two));
                i += 2;
            } else if "()=<>,.+-[]".contains(ch) {
                out.push(Tok::Op(ch.to_string()));
                i += 1;
            } else {
                return Err(format!("Invalid expression: unexpected '{ch}'"));
            }
        }
    }
    Ok(out)
}

struct Reader<'a> {
    t: Vec<Tok>,
    i: usize,
    names: &'a Map<String, Value>,
    values: &'a Map<String, Value>,
}

#[derive(Clone, Debug)]
enum Operand {
    Path(Vec<String>),
    Value(Value),
    IfNotExists(Vec<String>, Box<Operand>),
}

impl Reader<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.t.get(self.i)
    }
    fn keyword(&self, k: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(w)) if w.eq_ignore_ascii_case(k))
    }
    fn op(&self, o: &str) -> bool {
        matches!(self.peek(), Some(Tok::Op(x)) if x == o)
    }
    fn expect_op(&mut self, o: &str) -> Result<(), String> {
        if self.op(o) {
            self.i += 1;
            Ok(())
        } else {
            Err(format!(
                "Invalid expression: expected '{o}' at token {}",
                self.i
            ))
        }
    }
    fn segment(&mut self) -> Result<String, String> {
        match self.t.get(self.i).cloned() {
            Some(Tok::Name(n)) => {
                self.i += 1;
                self.names
                    .get(&format!("#{n}"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| format!("An expression attribute name used in the document path is not defined; attribute name: #{n}"))
            }
            Some(Tok::Ident(w)) => {
                if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(&w)) {
                    return Err(format!(
                        "Attribute name is a reserved keyword; reserved keyword: {w}"
                    ));
                }
                self.i += 1;
                Ok(w)
            }
            other => Err(format!(
                "Invalid expression: expected a path, found {other:?}"
            )),
        }
    }
    fn path(&mut self) -> Result<Vec<String>, String> {
        let mut p = vec![self.segment()?];
        while self.op(".") {
            self.i += 1;
            p.push(self.segment()?);
        }
        Ok(p)
    }
    fn operand(&mut self) -> Result<Operand, String> {
        match self.t.get(self.i).cloned() {
            Some(Tok::Val(v)) => {
                self.i += 1;
                self.values
                    .get(&format!(":{v}"))
                    .cloned()
                    .map(Operand::Value)
                    .ok_or_else(|| format!("An expression attribute value used in expression is not defined; attribute value: :{v}"))
            }
            Some(Tok::Ident(w)) if w == "if_not_exists" => {
                self.i += 1;
                self.expect_op("(")?;
                let p = self.path()?;
                self.expect_op(",")?;
                let v = self.operand()?;
                self.expect_op(")")?;
                Ok(Operand::IfNotExists(p, Box::new(v)))
            }
            _ => Ok(Operand::Path(self.path()?)),
        }
    }
}

pub fn get_path<'a>(item: &'a Map<String, Value>, path: &[String]) -> Option<&'a Value> {
    let mut v = item.get(&path[0])?;
    for seg in &path[1..] {
        v = v.get("M")?.get(seg)?;
    }
    Some(v)
}

fn resolve(item: &Map<String, Value>, o: &Operand) -> Option<Value> {
    match o {
        Operand::Path(p) => get_path(item, p).cloned(),
        Operand::Value(v) => Some(v.clone()),
        Operand::IfNotExists(p, d) => get_path(item, p).cloned().or_else(|| resolve(item, d)),
    }
}

fn num(v: &Value) -> Option<i128> {
    v.get("N")?.as_str()?.parse().ok()
}

/// Orders two values of one scalar type: strings by bytes, numbers by value. Other pairs do not compare.
fn order(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    if let (Some(x), Some(y)) = (
        a.get("S").and_then(Value::as_str),
        b.get("S").and_then(Value::as_str),
    ) {
        return Some(x.as_bytes().cmp(y.as_bytes()));
    }
    Some(num(a)?.cmp(&num(b)?))
}

impl Reader<'_> {
    fn or(&mut self, item: &Map<String, Value>) -> Result<bool, String> {
        let mut v = self.and(item)?;
        while self.keyword("OR") {
            self.i += 1;
            let r = self.and(item)?;
            v = v || r;
        }
        Ok(v)
    }
    fn and(&mut self, item: &Map<String, Value>) -> Result<bool, String> {
        let mut v = self.not(item)?;
        while self.keyword("AND") {
            self.i += 1;
            let r = self.not(item)?;
            v = v && r;
        }
        Ok(v)
    }
    fn not(&mut self, item: &Map<String, Value>) -> Result<bool, String> {
        if self.keyword("NOT") {
            self.i += 1;
            return Ok(!self.not(item)?);
        }
        self.atom(item)
    }
    fn atom(&mut self, item: &Map<String, Value>) -> Result<bool, String> {
        if self.op("(") {
            self.i += 1;
            let v = self.or(item)?;
            self.expect_op(")")?;
            return Ok(v);
        }
        for f in ["attribute_exists", "attribute_not_exists"] {
            if self.keyword(f) {
                self.i += 1;
                self.expect_op("(")?;
                let p = self.path()?;
                self.expect_op(")")?;
                let has = get_path(item, &p).is_some();
                return Ok(if f == "attribute_exists" { has } else { !has });
            }
        }
        if self.keyword("begins_with") {
            self.i += 1;
            self.expect_op("(")?;
            let a = self.operand()?;
            self.expect_op(",")?;
            let b = self.operand()?;
            self.expect_op(")")?;
            let (a, b) = (resolve(item, &a), resolve(item, &b));
            return Ok(match (a, b) {
                (Some(a), Some(b)) => match (
                    a.get("S").and_then(Value::as_str),
                    b.get("S").and_then(Value::as_str),
                ) {
                    (Some(x), Some(y)) => x.starts_with(y),
                    _ => false,
                },
                _ => false,
            });
        }
        let left = self.operand()?;
        let l = resolve(item, &left);
        if self.keyword("BETWEEN") {
            self.i += 1;
            let lo = self.operand()?;
            if !self.keyword("AND") {
                return Err("Invalid expression: BETWEEN needs AND".into());
            }
            self.i += 1;
            let hi = self.operand()?;
            let (lo, hi) = (resolve(item, &lo), resolve(item, &hi));
            if let (Some(lo), Some(hi)) = (&lo, &hi)
                && order(lo, hi) == Some(std::cmp::Ordering::Greater)
            {
                return Err("Invalid KeyConditionExpression: The BETWEEN operator requires upper bound to be greater than or equal to lower bound".into());
            }
            return Ok(match (l, lo, hi) {
                (Some(l), Some(lo), Some(hi)) => {
                    matches!(order(&l, &lo), Some(o) if o.is_ge())
                        && matches!(order(&l, &hi), Some(o) if o.is_le())
                }
                _ => false,
            });
        }
        let op = match self.peek() {
            Some(Tok::Op(o)) if ["=", "<>", "<", "<=", ">", ">="].contains(&o.as_str()) => {
                o.clone()
            }
            other => {
                return Err(format!(
                    "Invalid expression: expected a comparison, found {other:?}"
                ));
            }
        };
        self.i += 1;
        let right = self.operand()?;
        let r = resolve(item, &right);
        Ok(match (l, r) {
            (Some(l), Some(r)) => match op.as_str() {
                "=" => l == r,
                "<>" => l != r,
                _ => match order(&l, &r) {
                    Some(o) => match op.as_str() {
                        "<" => o.is_lt(),
                        "<=" => o.is_le(),
                        ">" => o.is_gt(),
                        _ => o.is_ge(),
                    },
                    None => false,
                },
            },
            _ => op == "<>",
        })
    }
}

fn reader<'a>(
    text: &str,
    names: &'a Map<String, Value>,
    values: &'a Map<String, Value>,
) -> Result<Reader<'a>, String> {
    Ok(Reader {
        t: tokens(text)?,
        i: 0,
        names,
        values,
    })
}

/// Whether `item` (an empty map for an absent item) meets the condition `text`.
pub fn eval_condition(
    text: &str,
    item: &Map<String, Value>,
    names: &Map<String, Value>,
    values: &Map<String, Value>,
) -> Result<bool, String> {
    let mut r = reader(text, names, values)?;
    let v = r.or(item)?;
    if r.i != r.t.len() {
        return Err(format!("Invalid expression: unread tokens from {}", r.i));
    }
    Ok(v)
}

fn set_path(item: &mut Map<String, Value>, path: &[String], v: Value) -> Result<(), String> {
    if path.len() == 1 {
        item.insert(path[0].clone(), v);
        return Ok(());
    }
    let inner = item
        .get_mut(&path[0])
        .and_then(|x| x.get_mut("M"))
        .and_then(Value::as_object_mut)
        .ok_or("The document path provided in the update expression is invalid for update")?;
    set_path(inner, &path[1..], v)
}

fn remove_path(item: &mut Map<String, Value>, path: &[String]) {
    if path.len() == 1 {
        item.remove(&path[0]);
    } else if let Some(inner) = item
        .get_mut(&path[0])
        .and_then(|x| x.get_mut("M"))
        .and_then(Value::as_object_mut)
    {
        remove_path(inner, &path[1..]);
    }
}

/// Applies the update `text` to `item`.
pub fn eval_update(
    text: &str,
    item: &mut Map<String, Value>,
    names: &Map<String, Value>,
    values: &Map<String, Value>,
) -> Result<(), String> {
    let mut r = reader(text, names, values)?;
    let before = item.clone();
    while r.i < r.t.len() {
        let clause = match r.peek() {
            Some(Tok::Ident(w)) => w.to_ascii_uppercase(),
            other => {
                return Err(format!(
                    "Invalid UpdateExpression: expected a clause, found {other:?}"
                ));
            }
        };
        r.i += 1;
        loop {
            let p = r.path()?;
            match clause.as_str() {
                "SET" => {
                    r.expect_op("=")?;
                    let a = r.operand()?;
                    let mut v = resolve(&before, &a).ok_or("The provided expression refers to an attribute that does not exist in the item")?;
                    if r.op("+") || r.op("-") {
                        let plus = r.op("+");
                        r.i += 1;
                        let b = r.operand()?;
                        let b = resolve(&before, &b).ok_or("The provided expression refers to an attribute that does not exist in the item")?;
                        let (x, y) = (
                            num(&v).ok_or(
                                "An operand in the update expression has an incorrect data type",
                            )?,
                            num(&b).ok_or(
                                "An operand in the update expression has an incorrect data type",
                            )?,
                        );
                        v = serde_json::json!({"N": (if plus { x + y } else { x - y }).to_string()});
                    }
                    set_path(item, &p, v)?;
                }
                "REMOVE" => remove_path(item, &p),
                "ADD" | "DELETE" => {
                    let a = r.operand()?;
                    let v = resolve(&before, &a).ok_or("ADD needs a value")?;
                    let cur = get_path(item, &p).cloned();
                    let next = match (v.get("N"), v.get("SS")) {
                        (Some(_), _) => {
                            serde_json::json!({"N": (cur.as_ref().and_then(num).unwrap_or(0) + num(&v).unwrap_or(0)).to_string()})
                        }
                        (_, Some(add)) => {
                            let mut set: Vec<Value> = cur
                                .and_then(|c| c.get("SS").and_then(Value::as_array).cloned())
                                .unwrap_or_default();
                            for e in add.as_array().cloned().unwrap_or_default() {
                                if clause == "ADD" && !set.contains(&e) {
                                    set.push(e);
                                } else if clause == "DELETE" {
                                    set.retain(|x| *x != e);
                                }
                            }
                            serde_json::json!({"SS": set})
                        }
                        _ => {
                            return Err(
                                "Invalid UpdateExpression: ADD needs a number or a set".into()
                            );
                        }
                    };
                    set_path(item, &p, next)?;
                }
                other => return Err(format!("Invalid UpdateExpression: unknown clause {other}")),
            }
            if r.op(",") {
                r.i += 1;
                continue;
            }
            break;
        }
    }
    Ok(())
}
