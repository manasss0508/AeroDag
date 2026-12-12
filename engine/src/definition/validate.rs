//! Parses workflow YAML and turns it into a validated `WorkflowDefinition`.
//! All semantic errors are collected and returned together.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;

use super::model::*;
use super::template::{self, Expr};

pub const MAX_TASKS: usize = 500;
pub const MAX_ATTEMPTS: u32 = 20;
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_TIMEOUT_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ValidationError {
    pub path: String,
    pub message: String,
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            write!(f, "{}", self.message)
        } else {
            write!(f, "{}: {}", self.path, self.message)
        }
    }
}

struct Errors(Vec<ValidationError>);

impl Errors {
    fn push(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.0.push(ValidationError {
            path: path.into(),
            message: message.into(),
        });
    }
}

/// Parses and validates a workflow YAML.
///
/// `available_handlers`: handlers registered by the submitting worker. When
/// `Some`, every task handler must be in this set.
pub fn parse_and_validate(
    yaml: &str,
    available_handlers: Option<&HashSet<String>>,
) -> Result<WorkflowDefinition, Vec<ValidationError>> {
    let raw: RawWorkflow = serde_yaml::from_str(yaml).map_err(|e| {
        vec![ValidationError {
            path: String::new(),
            message: format!("invalid YAML: {e}"),
        }]
    })?;
    validate(raw, available_handlers)
}

pub fn validate(
    raw: RawWorkflow,
    available_handlers: Option<&HashSet<String>>,
) -> Result<WorkflowDefinition, Vec<ValidationError>> {
    let mut errs = Errors(Vec::new());

    // --- workflow level -----------------------------------------------------
    if let Some(v) = &raw.api_version {
        if v != API_VERSION {
            errs.push("apiVersion", format!("unsupported '{v}', expected '{API_VERSION}'"));
        }
    }
    if !is_identifier(&raw.name) {
        errs.push("name", format!("'{}' must be snake_case: [a-z][a-z0-9_]*, max 64 chars", raw.name));
    }
    if raw.version == 0 {
        errs.push("version", "must be >= 1");
    }
    if raw.tasks.is_empty() {
        errs.push("tasks", "at least one task is required");
    }
    if raw.tasks.len() > MAX_TASKS {
        errs.push("tasks", format!("too many tasks ({}), max {MAX_TASKS}", raw.tasks.len()));
    }

    let defaults = raw.defaults.unwrap_or_default();
    let default_timeout = match &defaults.timeout {
        Some(t) => parse_timeout(t, "defaults.timeout", &mut errs).unwrap_or(DEFAULT_TIMEOUT_MS),
        None => DEFAULT_TIMEOUT_MS,
    };
    let default_retry = build_retry(
        &RetryPolicy::default(),
        defaults.retry.as_ref(),
        "defaults.retry",
        &mut errs,
    );

    // --- task ids -----------------------------------------------------------
    let mut index: HashMap<&str, usize> = HashMap::new();
    for (i, t) in raw.tasks.iter().enumerate() {
        let path = format!("tasks[{i}]");
        if !is_identifier(&t.id) {
            errs.push(format!("{path}.id"), format!("'{}' must be snake_case: [a-z][a-z0-9_]*, max 64 chars", t.id));
        }
        if index.insert(t.id.as_str(), i).is_some() {
            errs.push(format!("{path}.id"), format!("duplicate task id '{}'", t.id));
        }
    }

    // --- per task -----------------------------------------------------------
    let mut tasks = Vec::with_capacity(raw.tasks.len());
    for (i, t) in raw.tasks.iter().enumerate() {
        let path = format!("tasks[{i}] ({})", t.id);

        if !is_handler_name(&t.handler) {
            errs.push(format!("{path}.handler"), format!("'{}' is not a valid handler name", t.handler));
        } else if let Some(h) = available_handlers {
            if !h.contains(&t.handler) {
                let mut known: Vec<_> = h.iter().cloned().collect();
                known.sort();
                errs.push(
                    format!("{path}.handler"),
                    format!("handler '{}' is not registered by this worker (registered: [{}])", t.handler, known.join(", ")),
                );
            }
        }

        let mut seen = HashSet::new();
        for d in &t.depends_on {
            if d == &t.id {
                errs.push(format!("{path}.depends_on"), "task cannot depend on itself");
            } else if !index.contains_key(d.as_str()) {
                errs.push(format!("{path}.depends_on"), format!("unknown task '{d}'"));
            }
            if !seen.insert(d) {
                errs.push(format!("{path}.depends_on"), format!("duplicate dependency '{d}'"));
            }
        }

        let timeout_ms = match &t.timeout {
            Some(s) => parse_timeout(s, &format!("{path}.timeout"), &mut errs).unwrap_or(default_timeout),
            None => default_timeout,
        };
        let retry = build_retry(&default_retry, t.retry.as_ref(), &format!("{path}.retry"), &mut errs);

        let mut depends_on: Vec<String> = t.depends_on.clone();
        depends_on.dedup();
        tasks.push(TaskDefinition {
            id: t.id.clone(),
            handler: t.handler.clone(),
            depends_on,
            dependents: Vec::new(),
            input: t.input.clone(),
            timeout_ms,
            retry,
        });
    }

    // Structural problems make the graph checks meaningless.
    if !errs.0.is_empty() {
        return Err(errs.0);
    }

    // --- graph --------------------------------------------------------------
    for i in 0..tasks.len() {
        for d in tasks[i].depends_on.clone() {
            let j = index[d.as_str()];
            let id = tasks[i].id.clone();
            tasks[j].dependents.push(id);
        }
    }

    let topo_order = match topo_sort(&tasks) {
        Ok(o) => o,
        Err(cycle) => {
            errs.push("tasks", format!("dependency cycle detected involving: {}", cycle.join(", ")));
            return Err(errs.0);
        }
    };

    // ancestors[i] = every task that is guaranteed complete before task i runs.
    let mut ancestors: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for id in &topo_order {
        let t = &tasks[index[id.as_str()]];
        let mut set = BTreeSet::new();
        for d in &t.depends_on {
            set.insert(d.as_str());
            if let Some(a) = ancestors.get(d.as_str()) {
                set.extend(a.iter().copied());
            }
        }
        ancestors.insert(t.id.as_str(), set);
    }

    // --- templates ----------------------------------------------------------
    for (i, t) in tasks.iter().enumerate() {
        if let Some(input) = &t.input {
            let path = format!("tasks[{i}] ({}).input", t.id);
            let (exprs, syntax) = template::collect(input);
            for e in syntax {
                errs.push(path.clone(), e);
            }
            for e in exprs {
                if let Expr::TaskOutput { task, .. } = e {
                    if !index.contains_key(task.as_str()) {
                        errs.push(path.clone(), format!("references unknown task '{task}'"));
                    } else if !ancestors[t.id.as_str()].contains(task.as_str()) {
                        errs.push(
                            path.clone(),
                            format!("references 'tasks.{task}.output' but '{task}' is not a (transitive) dependency of '{}'; add it to depends_on", t.id),
                        );
                    }
                }
            }
        }
    }
    if let Some(output) = &raw.output {
        let (exprs, syntax) = template::collect(output);
        for e in syntax {
            errs.push("output", e);
        }
        for e in exprs {
            if let Expr::TaskOutput { task, .. } = e {
                if !index.contains_key(task.as_str()) {
                    errs.push("output", format!("references unknown task '{task}'"));
                }
            }
        }
    }

    if !errs.0.is_empty() {
        return Err(errs.0);
    }

    let roots = topo_order
        .iter()
        .filter(|id| tasks[index[id.as_str()]].depends_on.is_empty())
        .cloned()
        .collect();
    let leaves = topo_order
        .iter()
        .filter(|id| tasks[index[id.as_str()]].dependents.is_empty())
        .cloned()
        .collect();

    Ok(WorkflowDefinition {
        name: raw.name,
        version: raw.version,
        description: raw.description,
        tasks,
        output: raw.output,
        topo_order,
        roots,
        leaves,
    })
}

/// Kahn's algorithm. Returns the order, or the tasks left on a cycle.
fn topo_sort(tasks: &[TaskDefinition]) -> Result<Vec<String>, Vec<String>> {
    let mut indegree: HashMap<&str, usize> =
        tasks.iter().map(|t| (t.id.as_str(), t.depends_on.len())).collect();
    // Keep declaration order for determinism.
    let mut queue: VecDeque<&str> = tasks
        .iter()
        .filter(|t| t.depends_on.is_empty())
        .map(|t| t.id.as_str())
        .collect();
    let by_id: HashMap<&str, &TaskDefinition> = tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut order = Vec::with_capacity(tasks.len());
    while let Some(id) = queue.pop_front() {
        order.push(id.to_string());
        for dep in &by_id[id].dependents {
            let e = indegree.get_mut(dep.as_str()).unwrap();
            *e -= 1;
            if *e == 0 {
                queue.push_back(dep.as_str());
            }
        }
    }
    if order.len() == tasks.len() {
        Ok(order)
    } else {
        let mut left: Vec<String> = indegree
            .into_iter()
            .filter(|(_, d)| *d > 0)
            .map(|(id, _)| id.to_string())
            .collect();
        left.sort();
        Err(left)
    }
}

fn build_retry(base: &RetryPolicy, raw: Option<&RawRetry>, path: &str, errs: &mut Errors) -> RetryPolicy {
    let mut p = base.clone();
    let Some(r) = raw else { return p };
    if let Some(n) = r.max_attempts {
        if n == 0 || n > MAX_ATTEMPTS {
            errs.push(format!("{path}.max_attempts"), format!("must be between 1 and {MAX_ATTEMPTS}"));
        } else {
            p.max_attempts = n;
        }
    }
    if let Some(b) = &r.backoff {
        match b.as_str() {
            "fixed" => p.backoff = Backoff::Fixed,
            "exponential" => p.backoff = Backoff::Exponential,
            other => errs.push(format!("{path}.backoff"), format!("'{other}' must be 'fixed' or 'exponential'")),
        }
    }
    if let Some(s) = &r.initial_interval {
        if let Some(ms) = parse_duration_field(s, &format!("{path}.initial_interval"), errs) {
            p.initial_interval_ms = ms;
        }
    }
    if let Some(s) = &r.max_interval {
        if let Some(ms) = parse_duration_field(s, &format!("{path}.max_interval"), errs) {
            p.max_interval_ms = ms;
        }
    }
    if p.initial_interval_ms > p.max_interval_ms {
        errs.push(path.to_string(), "initial_interval must be <= max_interval");
    }
    p
}

fn parse_timeout(s: &str, path: &str, errs: &mut Errors) -> Option<u64> {
    let ms = parse_duration_field(s, path, errs)?;
    if ms == 0 || ms > MAX_TIMEOUT_MS {
        errs.push(path.to_string(), "must be between 1ms and 24h");
        return None;
    }
    Some(ms)
}

fn parse_duration_field(s: &str, path: &str, errs: &mut Errors) -> Option<u64> {
    match parse_duration_ms(s) {
        Some(ms) => Some(ms),
        None => {
            errs.push(path.to_string(), format!("invalid duration '{s}' (examples: 500ms, 30s, 5m, 1h)"));
            None
        }
    }
}

/// Parses `500ms`, `30s`, `5m`, `1h`, and combinations like `1m30s`.
pub fn parse_duration_ms(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut total: u64 = 0;
    let mut rest = s;
    while !rest.is_empty() {
        let num_end = rest.find(|c: char| !c.is_ascii_digit())?;
        if num_end == 0 {
            return None;
        }
        let n: u64 = rest[..num_end].parse().ok()?;
        rest = &rest[num_end..];
        let (mult, len) = if rest.starts_with("ms") {
            (1, 2)
        } else if rest.starts_with('s') {
            (1_000, 1)
        } else if rest.starts_with('m') {
            (60_000, 1)
        } else if rest.starts_with('h') {
            (3_600_000, 1)
        } else {
            return None;
        };
        total = total.checked_add(n.checked_mul(mult)?)?;
        rest = &rest[len..];
    }
    Some(total)
}

fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
        && s.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn is_handler_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
apiVersion: workflow/v1
name: create_order
version: 1
defaults:
  timeout: 10s
  retry: { max_attempts: 2, backoff: fixed, initial_interval: 500ms }
tasks:
  - id: validate_order
    handler: validate_order
    input: "{{ workflow.input }}"
  - id: charge_payment
    handler: charge_payment
    depends_on: [validate_order]
    timeout: 1m
    retry: { max_attempts: 5, backoff: exponential }
    input:
      order: "{{ tasks.validate_order.output }}"
  - id: reserve_inventory
    handler: reserve_inventory
    depends_on: [validate_order]
  - id: send_confirmation
    handler: send_confirmation
    depends_on: [charge_payment, reserve_inventory]
    input:
      order_id: "{{ tasks.validate_order.output.order_id }}"
output: "{{ tasks.send_confirmation.output }}"
"#;

    fn handlers(list: &[&str]) -> HashSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn all_handlers() -> HashSet<String> {
        handlers(&["validate_order", "charge_payment", "reserve_inventory", "send_confirmation"])
    }

    fn errors_of(yaml: &str) -> Vec<String> {
        parse_and_validate(yaml, Some(&all_handlers()))
            .unwrap_err()
            .into_iter()
            .map(|e| e.to_string())
            .collect()
    }

    #[test]
    fn valid_definition() {
        let d = parse_and_validate(VALID, Some(&all_handlers())).unwrap();
        assert_eq!(d.name, "create_order");
        assert_eq!(d.roots, vec!["validate_order"]);
        assert_eq!(d.leaves, vec!["send_confirmation"]);
        assert_eq!(d.topo_order.first().unwrap(), "validate_order");
        assert_eq!(d.topo_order.last().unwrap(), "send_confirmation");
        let v = d.task("validate_order").unwrap();
        assert_eq!(v.dependents, vec!["charge_payment", "reserve_inventory"]);
        assert_eq!(v.timeout_ms, 10_000);
        assert_eq!(v.retry.max_attempts, 2);
        assert_eq!(v.retry.backoff, Backoff::Fixed);
        let c = d.task("charge_payment").unwrap();
        assert_eq!(c.timeout_ms, 60_000);
        assert_eq!(c.retry.max_attempts, 5);
        assert_eq!(c.retry.backoff, Backoff::Exponential);
        assert_eq!(c.retry.initial_interval_ms, 500, "inherits defaults");
    }

    #[test]
    fn detects_cycle() {
        let errs = errors_of(
            r#"
name: w
version: 1
tasks:
  - { id: a, handler: validate_order, depends_on: [c] }
  - { id: b, handler: validate_order, depends_on: [a] }
  - { id: c, handler: validate_order, depends_on: [b] }
"#,
        );
        assert!(errs[0].contains("cycle"), "{errs:?}");
        assert!(errs[0].contains("a, b, c"), "{errs:?}");
    }

    #[test]
    fn reports_many_errors_at_once() {
        let errs = errors_of(
            r#"
name: Bad-Name
version: 0
tasks:
  - { id: a, handler: validate_order, depends_on: [missing, a] }
  - { id: a, handler: does_not_exist, timeout: 10 parsecs }
  - { id: b, handler: charge_payment, retry: { max_attempts: 0, backoff: linear } }
"#,
        );
        let joined = errs.join("\n");
        for needle in [
            "name: 'Bad-Name'",
            "version: must be >= 1",
            "unknown task 'missing'",
            "cannot depend on itself",
            "duplicate task id 'a'",
            "handler 'does_not_exist' is not registered",
            "invalid duration '10 parsecs'",
            "max_attempts: must be between",
            "'linear' must be 'fixed' or 'exponential'",
        ] {
            assert!(joined.contains(needle), "missing '{needle}' in:\n{joined}");
        }
    }

    #[test]
    fn template_must_reference_ancestor() {
        let errs = errors_of(
            r#"
name: w
version: 1
tasks:
  - { id: a, handler: validate_order }
  - { id: b, handler: charge_payment, input: "{{ tasks.c.output }}" }
  - { id: c, handler: reserve_inventory, depends_on: [a], input: { x: "{{ tasks.a.output.x }}", y: "{{ nope }}" } }
"#,
        );
        let joined = errs.join("\n");
        assert!(joined.contains("'c' is not a (transitive) dependency of 'b'"), "{joined}");
        assert!(joined.contains("invalid template expression 'nope'"), "{joined}");
        assert_eq!(errs.len(), 2, "{joined}");
    }

    #[test]
    fn transitive_dependency_is_allowed() {
        let yaml = r#"
name: w
version: 1
tasks:
  - { id: a, handler: validate_order }
  - { id: b, handler: charge_payment, depends_on: [a] }
  - { id: c, handler: reserve_inventory, depends_on: [b], input: "{{ tasks.a.output }}" }
"#;
        assert!(parse_and_validate(yaml, Some(&all_handlers())).is_ok());
    }

    #[test]
    fn unknown_fields_rejected() {
        let errs = errors_of("name: w\nversion: 1\ntasks: []\nfoo: bar\n");
        assert!(errs[0].contains("unknown field `foo`"), "{errs:?}");
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration_ms("500ms"), Some(500));
        assert_eq!(parse_duration_ms("30s"), Some(30_000));
        assert_eq!(parse_duration_ms("1m30s"), Some(90_000));
        assert_eq!(parse_duration_ms("2h"), Some(7_200_000));
        assert_eq!(parse_duration_ms("10"), None);
        assert_eq!(parse_duration_ms("s"), None);
    }

    #[test]
    fn backoff_delays() {
        let p = RetryPolicy {
            max_attempts: 5,
            backoff: Backoff::Exponential,
            initial_interval_ms: 1000,
            max_interval_ms: 5000,
        };
        assert_eq!(p.delay_after(1).as_millis(), 1000);
        assert_eq!(p.delay_after(2).as_millis(), 2000);
        assert_eq!(p.delay_after(3).as_millis(), 4000);
        assert_eq!(p.delay_after(4).as_millis(), 5000);
    }
}
