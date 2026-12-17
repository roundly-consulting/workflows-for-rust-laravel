//! Small helpers: suggestions, randomness and PHP's JSON encoding.

use std::fmt::Write as _;

use serde_json::{Map, Value};

/// The registered name closest to `needle` (Levenshtein distance under 3, ties alphabetical).
pub(crate) fn closest<'a>(needle: &str, known: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut best: Option<&str> = None;
    let mut distance = 3;
    for candidate in known {
        if candidate == needle {
            continue;
        }
        let current = levenshtein(needle, candidate);
        if current < distance || (current == distance && best.is_some_and(|best| candidate < best)) {
            best = Some(candidate);
            distance = current;
        }
    }
    best.map(ToOwned::to_owned)
}

/// A fresh ULID as PHP's `(string) Str::ulid()` prints it: upper case. Instance ulids, webhook ids
/// and claim tokens are stored that way, as the PHP twin stores them (Laravel Rust 0.4's
/// `laravel::str::Ulid` prints lower case).
pub(crate) fn ulid_text() -> String {
    laravel::str::ulid().to_string().to_ascii_uppercase()
}

fn levenshtein(a: &str, b: &str) -> usize {
    let a = a.as_bytes();
    let b = b.as_bytes();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut current = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            let value = (previous[j] + cost).min(previous[j + 1] + 1).min(current[j] + 1);
            current.push(value);
        }
        previous = current;
    }
    previous[b.len()]
}

/// A random number in `0..bound` (`bound` > 0).
pub(crate) fn random_below(bound: u64) -> u64 {
    if bound <= 1 {
        return 0;
    }
    let bytes = laravel::str::uuid().into_bytes();
    let mut value = 0_u64;
    for byte in bytes.iter().take(8) {
        value = (value << 8) | u64::from(*byte);
    }
    value % bound
}

/// A random float in `0.0..1.0`.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn random_unit() -> f64 {
    random_below(1 << 53) as f64 / (1_u64 << 53) as f64
}

/// PHP `json_encode` flags the package uses.
#[derive(Debug, Clone, Copy, Default)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct PhpJson {
    pub unescaped_slashes: bool,
    pub unescaped_unicode: bool,
    pub preserve_zero_fraction: bool,
    pub pretty: bool,
}

impl PhpJson {
    /// `JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_PRESERVE_ZERO_FRACTION`.
    pub(crate) const CANONICAL: Self = Self {
        unescaped_slashes: true,
        unescaped_unicode: true,
        preserve_zero_fraction: true,
        pretty: false,
    };
    /// PHP's defaults.
    pub(crate) const DEFAULT: Self = Self {
        unescaped_slashes: false,
        unescaped_unicode: false,
        preserve_zero_fraction: false,
        pretty: false,
    };
    /// `JSON_PRESERVE_ZERO_FRACTION`.
    pub(crate) const ZERO_FRACTION: Self = Self {
        unescaped_slashes: false,
        unescaped_unicode: false,
        preserve_zero_fraction: true,
        pretty: false,
    };
    /// `JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE`.
    pub(crate) const UNESCAPED: Self = Self {
        unescaped_slashes: true,
        unescaped_unicode: true,
        preserve_zero_fraction: false,
        pretty: false,
    };
}

/// Encodes a value as PHP's `json_encode` does with `flags` (empty objects come out as `[]`,
/// since PHP holds them as empty arrays).
pub(crate) fn php_json(value: &Value, flags: PhpJson) -> String {
    let mut out = String::new();
    write_value(&mut out, value, flags, 0);
    out
}

fn write_value(out: &mut String, value: &Value, flags: PhpJson, depth: usize) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => {
            if number.is_f64() {
                out.push_str(&php_float(
                    number.as_f64().unwrap_or_default(),
                    flags.preserve_zero_fraction,
                ));
            } else {
                out.push_str(&number.to_string());
            }
        }
        Value::String(text) => write_string(out, text, flags),
        Value::Array(list) => write_list(out, list.iter(), list.len(), flags, depth),
        Value::Object(map) if map.is_empty() => out.push_str("[]"),
        Value::Object(map) => write_map(out, map, flags, depth),
    }
}

/// A float as PHP's `json_encode` prints it (`serialize_precision = -1`): the shortest round-trip
/// digits, in exponent form (`1.0e+20`, `2.5e-5`) when the decimal point sits more than 17 places
/// right or more than 3 places left of the first digit (`zend_gcvt`), else in fixed form.
pub(crate) fn php_float(float: f64, zero_fraction: bool) -> String {
    let fraction = if zero_fraction { ".0" } else { "" };
    if float == 0.0 {
        let sign = if float.is_sign_negative() { "-" } else { "" };
        return format!("{sign}0{fraction}");
    }
    let scientific = format!("{float:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((scientific.as_str(), "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if !(-4..17).contains(&exponent) {
        let mantissa = if mantissa.contains('.') {
            mantissa.to_owned()
        } else {
            format!("{mantissa}.0")
        };
        let sign = if exponent < 0 { '-' } else { '+' };
        return format!("{mantissa}e{sign}{}", exponent.unsigned_abs());
    }
    let fixed = format!("{float}");
    if fixed.contains('.') {
        fixed
    } else {
        format!("{fixed}{fraction}")
    }
}

fn indent(out: &mut String, flags: PhpJson, depth: usize) {
    if flags.pretty {
        out.push('\n');
        for _ in 0..depth {
            out.push_str("    ");
        }
    }
}

fn write_list<'a>(out: &mut String, items: impl Iterator<Item = &'a Value>, len: usize, flags: PhpJson, depth: usize) {
    if len == 0 {
        out.push_str("[]");
        return;
    }
    out.push('[');
    for (index, item) in items.enumerate() {
        if index > 0 {
            out.push(',');
        }
        indent(out, flags, depth + 1);
        write_value(out, item, flags, depth + 1);
    }
    indent(out, flags, depth);
    out.push(']');
}

fn write_map(out: &mut String, map: &Map<String, Value>, flags: PhpJson, depth: usize) {
    out.push('{');
    for (index, (key, item)) in map.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        indent(out, flags, depth + 1);
        write_string(out, key, flags);
        out.push(':');
        if flags.pretty {
            out.push(' ');
        }
        write_value(out, item, flags, depth + 1);
    }
    indent(out, flags, depth);
    out.push('}');
}

fn write_string(out: &mut String, text: &str, flags: PhpJson) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '/' if !flags.unescaped_slashes => out.push_str("\\/"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c if !c.is_ascii() && !flags.unescaped_unicode => {
                let mut buffer = [0_u16; 2];
                for unit in c.encode_utf16(&mut buffer) {
                    let _ = write!(out, "\\u{unit:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// PHP `Decimals::normalize`: a canonical decimal string (`"007.50"` → `"7.5"`), or `None`.
pub(crate) fn decimal(value: &Value) -> Option<String> {
    let text = match value {
        Value::Number(number) if number.is_i64() || number.is_u64() => return Some(number.to_string()),
        Value::Number(number) => {
            let float = number.as_f64()?;
            if !float.is_finite() {
                return None;
            }
            let fixed = format!("{float:.10}");
            fixed.trim_end_matches('0').trim_end_matches('.').to_owned()
        }
        Value::String(text) => text.trim().to_owned(),
        _ => return None,
    };
    let (sign, rest) = match text.as_bytes().first() {
        Some(b'-') => ("-", &text[1..]),
        Some(b'+') => ("", &text[1..]),
        _ => ("", text.as_str()),
    };
    let (integer, fraction) = rest
        .split_once('.')
        .map_or((rest, None), |(integer, fraction)| (integer, Some(fraction)));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(integer) || fraction.is_some_and(|fraction| !digits(fraction)) {
        return None;
    }
    let integer = integer.trim_start_matches('0');
    let integer = if integer.is_empty() { "0" } else { integer };
    let fraction = fraction.unwrap_or_default().trim_end_matches('0');
    if integer == "0" && fraction.is_empty() {
        return Some("0".to_owned());
    }
    Some(if fraction.is_empty() {
        format!("{sign}{integer}")
    } else {
        format!("{sign}{integer}.{fraction}")
    })
}

/// PHP `Decimals::compare`.
pub(crate) fn compare_decimals(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    let (a, b) = (decimal(a)?, decimal(b)?);
    let (negative_a, negative_b) = (a.starts_with('-'), b.starts_with('-'));
    if negative_a != negative_b {
        return Some(if negative_a {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Greater
        });
    }
    let absolute = |text: &str| {
        let text = text.trim_start_matches('-');
        let (integer, fraction) = text.split_once('.').unwrap_or((text, ""));
        (integer.to_owned(), fraction.to_owned())
    };
    let ((int_a, frac_a), (int_b, frac_b)) = (absolute(&a), absolute(&b));
    let length = frac_a.len().max(frac_b.len());
    let ordering = int_a
        .len()
        .cmp(&int_b.len())
        .then_with(|| int_a.cmp(&int_b))
        .then_with(|| format!("{frac_a:0<length$}").cmp(&format!("{frac_b:0<length$}")));
    Some(if negative_a { ordering.reverse() } else { ordering })
}

/// A generated step type file (`make:workflow-step`).
pub(crate) struct StepStub {
    pub module: String,
    pub source: String,
}

/// The step type stub for the type `name` (`SendInvoiceStep` → key `app.send_invoice`).
pub(crate) fn step_stub(name: &str) -> Option<StepStub> {
    let valid = name.chars().next().is_some_and(|first| first.is_ascii_uppercase())
        && name.chars().all(|character| character.is_ascii_alphanumeric());
    if !valid {
        return None;
    }
    let snake = |text: &str| {
        let mut out = String::new();
        for (index, character) in text.chars().enumerate() {
            if character.is_ascii_uppercase() && index > 0 {
                out.push('_');
            }
            out.push(character.to_ascii_lowercase());
        }
        out
    };
    let base = name
        .strip_suffix("Step")
        .filter(|base| !base.is_empty())
        .unwrap_or(name);
    let key = format!("app.{}", snake(base));
    let words = snake(base).replace('_', " ");
    let mut label = words.chars();
    let label = label
        .next()
        .map_or_default(|first| first.to_ascii_uppercase().to_string() + label.as_str());
    let source = STEP_STUB
        .replace("{{ class }}", name)
        .replace("{{ key }}", &key)
        .replace("{{ label }}", &label);
    Some(StepStub {
        module: snake(name),
        source,
    })
}

const STEP_STUB: &str = r#"use serde_json::{Map, Value};
use workflows_for_rust_laravel::schema::{ConfigSchema, Prop};
use workflows_for_rust_laravel::steps::{StepContext, StepOutcome, StepResult, StepType};

/// Register it on the provider: `WorkflowsServiceProvider::new().step(Arc::new({{ class }}))`.
pub struct {{ class }};

#[workflows_for_rust_laravel::async_trait]
impl StepType for {{ class }} {
    fn key(&self) -> String {
        "{{ key }}".to_owned()
    }

    fn label(&self) -> String {
        "{{ label }}".to_owned()
    }

    fn has_side_effects(&self) -> bool {
        true
    }

    /// The ability the authorization hook checks before each run (None = none).
    fn ability(&self) -> Option<String> {
        None
    }

    fn config_schema(&self) -> Value {
        ConfigSchema::object(false).string("title", Prop::required(), None, Some(200), None, None).to_value()
    }

    async fn handle(&self, context: &StepContext) -> StepOutcome {
        // Run each external effect once per visit: context.once("name", || async { .. }), and pass
        // context.idempotency_key() to anything outside the database.
        let _ = context;
        Ok(StepResult::complete("next", Map::new()))
    }
}
"#;

/// Runs `work` in a transaction. When the work committed but an after-commit callback failed (a
/// host listener of a package event, a job dispatch), the data stands: the failure is reported and
/// the committed value comes back, so the caller neither retries a write that landed nor skips the
/// work that follows the commit.
pub(crate) async fn committed<T, F>(work: F) -> laravel::Result<T>
where
    T: Clone,
    F: AsyncFnOnce() -> laravel::Result<T>,
{
    let mut value: Option<T> = None;
    let result = laravel::db::transaction(async |_| {
        let done = work().await?;
        value = Some(done.clone());
        Ok(done)
    })
    .await;
    match result {
        Err(error) if error.downcast_ref::<laravel::db::AfterCommitError>().is_some() => match value {
            Some(value) => {
                laravel::report(error);
                Ok(value)
            }
            None => Err(error),
        },
        other => other,
    }
}
