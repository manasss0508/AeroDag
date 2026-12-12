//! `{{ ... }}` templates used in task `input` and workflow `output`.
//!
//! Supported expressions:
//!   workflow.input[.path...]        the JSON passed to ExecuteWorkflow
//!   workflow.id | workflow.name     instance metadata
//!   tasks.<task_id>.output[.path...] output of a completed task
//!
//! Path segments are object keys or array indexes (`items.0.sku`).
//! A string that is exactly one template (`"{{ tasks.a.output }}"`) is replaced
//! by the raw JSON value; templates embedded in longer strings are interpolated
//! as text. Missing paths resolve to `null`.

use std::collections::HashMap;

use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    WorkflowInput(Vec<String>),
    WorkflowId,
    WorkflowName,
    TaskOutput { task: String, path: Vec<String> },
}

pub struct RenderContext<'a> {
    pub workflow_id: &'a str,
    pub workflow_name: &'a str,
    pub input: &'a Value,
    pub outputs: &'a HashMap<String, Value>,
}

pub fn parse_expr(raw: &str) -> Result<Expr, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty template expression".into());
    }
    let parts: Vec<&str> = s.split('.').collect();
    if parts.iter().any(|p| p.is_empty() || p.contains(char::is_whitespace)) {
        return Err(format!("invalid template expression '{s}'"));
    }
    match parts.as_slice() {
        ["workflow", "input", rest @ ..] => Ok(Expr::WorkflowInput(to_vec(rest))),
        ["workflow", "id"] => Ok(Expr::WorkflowId),
        ["workflow", "name"] => Ok(Expr::WorkflowName),
        ["tasks", task, "output", rest @ ..] => Ok(Expr::TaskOutput {
            task: task.to_string(),
            path: to_vec(rest),
        }),
        ["tasks", task, ..] => Err(format!(
            "invalid template expression '{s}': expected 'tasks.{task}.output[.path]'"
        )),
        _ => Err(format!(
            "invalid template expression '{s}': must start with 'workflow.input', 'workflow.id', 'workflow.name' or 'tasks.<id>.output'"
        )),
    }
}

fn to_vec(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|p| p.to_string()).collect()
}

/// Splits a string into literal text and template expressions.
enum Piece<'a> {
    Text(&'a str),
    Template(&'a str),
}

fn split(s: &str) -> Result<Vec<Piece<'_>>, String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(start) = rest.find("{{") {
        if start > 0 {
            out.push(Piece::Text(&rest[..start]));
        }
        let after = &rest[start + 2..];
        let end = after
            .find("}}")
            .ok_or_else(|| format!("unclosed '{{{{' in \"{s}\""))?;
        out.push(Piece::Template(&after[..end]));
        rest = &after[end + 2..];
    }
    if !rest.is_empty() {
        if rest.contains("}}") {
            return Err(format!("unmatched '}}}}' in \"{s}\""));
        }
        out.push(Piece::Text(rest));
    }
    Ok(out)
}

/// Collects every expression in a JSON value (recursively), or the syntax errors.
pub fn collect(value: &Value) -> (Vec<Expr>, Vec<String>) {
    let mut exprs = Vec::new();
    let mut errors = Vec::new();
    walk(value, &mut |s| match split(s) {
        Ok(pieces) => {
            for p in pieces {
                if let Piece::Template(t) = p {
                    match parse_expr(t) {
                        Ok(e) => exprs.push(e),
                        Err(e) => errors.push(e),
                    }
                }
            }
        }
        Err(e) => errors.push(e),
    });
    (exprs, errors)
}

fn walk(value: &Value, f: &mut impl FnMut(&str)) {
    match value {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter().for_each(|v| walk(v, f)),
        Value::Object(o) => o.values().for_each(|v| walk(v, f)),
        _ => {}
    }
}

/// Renders a template value. Assumes it was validated at registration time;
/// invalid fragments are left as-is.
pub fn render(value: &Value, ctx: &RenderContext<'_>) -> Value {
    match value {
        Value::String(s) => render_string(s, ctx),
        Value::Array(a) => Value::Array(a.iter().map(|v| render(v, ctx)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| (k.clone(), render(v, ctx)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn render_string(s: &str, ctx: &RenderContext<'_>) -> Value {
    let Ok(pieces) = split(s) else {
        return Value::String(s.to_string());
    };
    // Exactly one template and nothing else -> raw JSON value.
    if let [Piece::Template(t)] = pieces.as_slice() {
        return match parse_expr(t) {
            Ok(e) => eval(&e, ctx),
            Err(_) => Value::String(s.to_string()),
        };
    }
    let mut out = String::new();
    for p in pieces {
        match p {
            Piece::Text(t) => out.push_str(t),
            Piece::Template(t) => match parse_expr(t) {
                Ok(e) => match eval(&e, ctx) {
                    Value::String(v) => out.push_str(&v),
                    Value::Null => {}
                    v => out.push_str(&v.to_string()),
                },
                Err(_) => {
                    out.push_str("{{");
                    out.push_str(t);
                    out.push_str("}}");
                }
            },
        }
    }
    Value::String(out)
}

fn eval(expr: &Expr, ctx: &RenderContext<'_>) -> Value {
    match expr {
        Expr::WorkflowId => Value::String(ctx.workflow_id.to_string()),
        Expr::WorkflowName => Value::String(ctx.workflow_name.to_string()),
        Expr::WorkflowInput(path) => lookup(ctx.input, path),
        Expr::TaskOutput { task, path } => ctx
            .outputs
            .get(task)
            .map(|v| lookup(v, path))
            .unwrap_or(Value::Null),
    }
}

fn lookup(root: &Value, path: &[String]) -> Value {
    let mut cur = root;
    for seg in path {
        let next = match cur {
            Value::Object(o) => o.get(seg),
            Value::Array(a) => seg.parse::<usize>().ok().and_then(|i| a.get(i)),
            _ => None,
        };
        match next {
            Some(v) => cur = v,
            None => return Value::Null,
        }
    }
    cur.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_raw_and_interpolated() {
        let input = json!({"order_id": "o-1", "items": [{"sku": "A"}]});
        let mut outputs = HashMap::new();
        outputs.insert("charge".to_string(), json!({"amount": 42, "ok": true}));
        let ctx = RenderContext {
            workflow_id: "wf-1",
            workflow_name: "demo",
            input: &input,
            outputs: &outputs,
        };
        let tpl = json!({
            "whole": "{{ tasks.charge.output }}",
            "amount": "{{ tasks.charge.output.amount }}",
            "sku": "{{workflow.input.items.0.sku}}",
            "msg": "order {{ workflow.input.order_id }} charged {{ tasks.charge.output.amount }}",
            "missing": "{{ tasks.nope.output.x }}",
            "n": 5
        });
        let out = render(&tpl, &ctx);
        assert_eq!(out["whole"], json!({"amount": 42, "ok": true}));
        assert_eq!(out["amount"], json!(42));
        assert_eq!(out["sku"], json!("A"));
        assert_eq!(out["msg"], json!("order o-1 charged 42"));
        assert_eq!(out["missing"], Value::Null);
        assert_eq!(out["n"], json!(5));
    }

    #[test]
    fn collects_errors() {
        let (_, errs) = collect(&json!(["{{ foo.bar }}", "{{ tasks.a }}", "{{ unclosed"]));
        assert_eq!(errs.len(), 3, "{errs:?}");
    }
}
