//! Manual-trigger input validation (the PHP `TriggerInputs::validate`, which runs Laravel's
//! validator). Laravel Rust validates typed structs, not a rule list chosen at runtime, so the
//! handful of rules a trigger may declare are applied here with the PHP validator's semantics and
//! its default English messages.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde_json::{Map, Value};

use crate::enums::FieldType;
use crate::error::{Result, WorkflowsError};

/// Laravel's `Str::isUrl` pattern (derived from Symfony's `UrlValidator`): its protocol allow-list
/// and host grammar. PCRE's possessive `++` is plain `+` here: the finite automaton never
/// backtracks, and no class it guards overlaps what follows.
const URL_PATTERN: &str = r"(?ix)^
            (aaa|aaas|about|acap|acct|acd|acr|adiumxtra|adt|afp|afs|aim|amss|android|appdata|apt|ark|attachment|aw|barion|beshare|bitcoin|bitcoincash|blob|bolo|browserext|calculator|callto|cap|cast|casts|chrome|chrome-extension|cid|coap|coap\+tcp|coap\+ws|coaps|coaps\+tcp|coaps\+ws|com-eventbrite-attendee|content|conti|crid|cvs|dab|data|dav|diaspora|dict|did|dis|dlna-playcontainer|dlna-playsingle|dns|dntp|dpp|drm|drop|dtn|dvb|ed2k|elsi|example|facetime|fax|feed|feedready|file|filesystem|finger|first-run-pen-experience|fish|fm|ftp|fuchsia-pkg|geo|gg|git|gizmoproject|go|gopher|graph|gtalk|h323|ham|hcap|hcp|http|https|hxxp|hxxps|hydrazone|iax|icap|icon|im|imap|info|iotdisco|ipn|ipp|ipps|irc|irc6|ircs|iris|iris\.beep|iris\.lwz|iris\.xpc|iris\.xpcs|isostore|itms|jabber|jar|jms|keyparc|lastfm|ldap|ldaps|leaptofrogans|lorawan|lvlt|magnet|mailserver|mailto|maps|market|message|mid|mms|modem|mongodb|moz|ms-access|ms-browser-extension|ms-calculator|ms-drive-to|ms-enrollment|ms-excel|ms-eyecontrolspeech|ms-gamebarservices|ms-gamingoverlay|ms-getoffice|ms-help|ms-infopath|ms-inputapp|ms-lockscreencomponent-config|ms-media-stream-id|ms-mixedrealitycapture|ms-mobileplans|ms-officeapp|ms-people|ms-project|ms-powerpoint|ms-publisher|ms-restoretabcompanion|ms-screenclip|ms-screensketch|ms-search|ms-search-repair|ms-secondary-screen-controller|ms-secondary-screen-setup|ms-settings|ms-settings-airplanemode|ms-settings-bluetooth|ms-settings-camera|ms-settings-cellular|ms-settings-cloudstorage|ms-settings-connectabledevices|ms-settings-displays-topology|ms-settings-emailandaccounts|ms-settings-language|ms-settings-location|ms-settings-lock|ms-settings-nfctransactions|ms-settings-notifications|ms-settings-power|ms-settings-privacy|ms-settings-proximity|ms-settings-screenrotation|ms-settings-wifi|ms-settings-workplace|ms-spd|ms-sttoverlay|ms-transit-to|ms-useractivityset|ms-virtualtouchpad|ms-visio|ms-walk-to|ms-whiteboard|ms-whiteboard-cmd|ms-word|msnim|msrp|msrps|mss|mtqp|mumble|mupdate|mvn|news|nfs|ni|nih|nntp|notes|ocf|oid|onenote|onenote-cmd|opaquelocktoken|openpgp4fpr|pack|palm|paparazzi|payto|pkcs11|platform|pop|pres|prospero|proxy|pwid|psyc|pttp|qb|query|redis|rediss|reload|res|resource|rmi|rsync|rtmfp|rtmp|rtsp|rtsps|rtspu|s3|secondlife|service|session|sftp|sgn|shttp|sieve|simpleledger|sip|sips|skype|smb|sms|smtp|snews|snmp|soap\.beep|soap\.beeps|soldat|spiffe|spotify|ssh|steam|stun|stuns|submit|svn|tag|teamspeak|tel|teliaeid|telnet|tftp|tg|things|thismessage|tip|tn3270|tool|ts3server|turn|turns|tv|udp|unreal|urn|ut2004|v-event|vemmi|ventrilo|videotex|vnc|view-source|wais|webcal|wpid|ws|wss|wtai|wyciwyg|xcon|xcon-userid|xfire|xmlrpc\.beep|xmlrpc\.beeps|xmpp|xri|ymsgr|z39\.50|z39\.50r|z39\.50s)://                                 # protocol
            (((?:[\_\.\pL\pN-]|%[0-9A-Fa-f]{2})+:)?((?:[\_\.\pL\pN-]|%[0-9A-Fa-f]{2})+)@)?  # basic auth
            (
                (?:
                    (?:
                        (?:[\pL\pN\pS\pM\-\_]+\.)+
                        (?:
                            (?:xn--[a-z0-9-]+)     # punycode in tld
                            |
                            (?:[\pL\pN\pM]+)       # no punycode in tld
                        )
                    )                               # a multi-level domain name
                        |
                    [a-z0-9\-\_]+                  # a single-level domain name
                )\.?
                    |                               # or
                \d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}  # an IP address
                    |                               # or
                \[
                    (?:(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){6})(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:::(?:(?:(?:[0-9a-f]{1,4})):){5})(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:(?:(?:(?:[0-9a-f]{1,4})))?::(?:(?:(?:[0-9a-f]{1,4})):){4})(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){0,1}(?:(?:[0-9a-f]{1,4})))?::(?:(?:(?:[0-9a-f]{1,4})):){3})(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){0,2}(?:(?:[0-9a-f]{1,4})))?::(?:(?:(?:[0-9a-f]{1,4})):){2})(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){0,3}(?:(?:[0-9a-f]{1,4})))?::(?:(?:[0-9a-f]{1,4})):)(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){0,4}(?:(?:[0-9a-f]{1,4})))?::)(?:(?:(?:(?:(?:[0-9a-f]{1,4})):(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9]))\.){3}(?:(?:25[0-5]|(?:[1-9]|1[0-9]|2[0-4])?[0-9])))))))|(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){0,5}(?:(?:[0-9a-f]{1,4})))?::)(?:(?:[0-9a-f]{1,4})))|(?:(?:(?:(?:(?:(?:[0-9a-f]{1,4})):){0,6}(?:(?:[0-9a-f]{1,4})))?::))))
                \]  # an IPv6 address
            )
            (:[0-9]+)?                              # a port (optional)
            (?:/ (?:[\pL\pN\-._\~!$&'()*+,;=:@]|%[0-9A-Fa-f]{2})* )*          # a path
            (?:\? (?:[\pL\pN\-._\~!$&'\[\]()*+,;=:@/?]|%[0-9A-Fa-f]{2})* )?   # a query (optional)
            (?:\# (?:[\pL\pN\-._\~!$&'()*+,;=:@/?]|%[0-9A-Fa-f]{2})* )?       # a fragment (optional)
        $";

static URL: LazyLock<Option<regex::Regex>> =
    LazyLock::new(|| regex::RegexBuilder::new(URL_PATTERN).size_limit(1 << 24).build().ok());

/// Laravel's default `email` rule (egulias' RFC validation, no DNS): a dot-atom or quoted local
/// part, and a domain of hyphenated labels or an address literal.
fn is_email(text: &str) -> bool {
    let Some((local, domain)) = text.rsplit_once('@') else {
        return false;
    };
    local_part(local) && email_domain(domain)
}

fn local_part(local: &str) -> bool {
    if let Some(quoted) = local.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) {
        let mut escaped = false;
        for character in quoted.chars() {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' || character.is_control() {
                return false;
            }
        }
        return !escaped;
    }
    let atext = |character: char| character.is_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(character);
    !local.is_empty() && local.split('.').all(|atom| !atom.is_empty() && atom.chars().all(atext))
}

fn email_domain(domain: &str) -> bool {
    if let Some(literal) = domain.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        return literal.parse::<std::net::Ipv4Addr>().is_ok()
            || literal
                .strip_prefix("IPv6:")
                .is_some_and(|address| address.parse::<std::net::Ipv6Addr>().is_ok());
    }
    !domain.is_empty()
        && domain.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|character| character.is_alphanumeric() || character == '-')
        })
}

enum Rule {
    Required,
    Nullable,
    Kind(&'static str),
    Party,
    In(Vec<String>),
    Max(u64),
    Min(u64),
    Email,
    Url,
}

fn attribute(name: &str) -> String {
    name.replace('_', " ")
}

fn line(template: &str, name: &str, replace: &[(&str, String)]) -> String {
    let mut message = template.replace(":attribute", &attribute(name));
    for (key, value) in replace {
        message = message.replace(&format!(":{key}"), value);
    }
    message
}

fn trimmed_int(text: &str) -> bool {
    let text = text.trim();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (digits == "0" || !digits.starts_with('0'))
        && text.parse::<i64>().is_ok()
}

/// PHP `filter_var($value, FILTER_VALIDATE_INT) !== false`.
fn is_integer(value: &Value) -> bool {
    match value {
        Value::Number(number) => {
            number.is_i64()
                || number
                    .as_f64()
                    // PHP casts the float to a string first (`precision` 14): from 1e14 on
                    // it reads `1.0E+14`, which is no integer.
                    .is_some_and(|float| float.fract() == 0.0 && float.abs() < 1e14)
        }
        Value::Bool(flag) => *flag,
        Value::String(text) => trimmed_int(text),
        _ => false,
    }
}

/// PHP `is_numeric`.
fn is_numeric(value: &Value) -> bool {
    match value {
        Value::Number(_) => true,
        Value::String(text) => {
            let text = text
                .trim_start_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C'])
                .trim_end();
            !text.is_empty()
                && text.parse::<f64>().is_ok_and(f64::is_finite)
                && !text.contains(['x', 'X', '_'])
                && !text.eq_ignore_ascii_case("inf")
        }
        _ => false,
    }
}

/// Laravel `validateDate`: a string or number `strtotime` reads and `checkdate` accepts.
fn is_date(value: &Value) -> bool {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => crate::php::number_string(number),
        _ => return false,
    };
    if text.trim().is_empty() {
        return false;
    }
    compact_date(&text) || crate::values::date(&Value::String(text), &laravel::time::tz::TimeZone::UTC).is_some()
}

/// `YYYYMMDD`, a `strtotime` format of its own.
fn compact_date(text: &str) -> bool {
    text.len() == 8
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && laravel::time::civil::Date::strptime("%Y%m%d", text).is_ok()
}

fn size(value: &Value, numeric: bool) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    match value {
        Value::Number(number) if numeric => number.as_f64().unwrap_or_default(),
        Value::String(text) if numeric && is_numeric(value) => text.trim().parse::<f64>().unwrap_or_default(),
        Value::Array(items) => items.len() as f64,
        Value::Object(map) => map.len() as f64,
        other => crate::php::string(other).map_or(0, |text| text.chars().count()) as f64,
    }
}

/// The attribute type a size message names (Laravel `getAttributeType`): by the rules, never by
/// the value.
fn kind_of(rules: &[Rule]) -> &'static str {
    if rules.iter().any(|rule| matches!(rule, Rule::Kind("array"))) {
        "array"
    } else {
        "string"
    }
}

/// Validates `input` against the trigger's declared inputs; returns the validated values.
pub(crate) async fn validate(trigger: &Value, input: &Map<String, Value>) -> Result<Map<String, Value>> {
    let definitions = crate::php::list(trigger.get("inputs"));
    if definitions.is_empty() {
        return Ok(input.clone());
    }
    let mut rules: Vec<(String, Vec<Rule>, bool)> = Vec::new();
    for definition in &definitions {
        let Some(name) = definition.get("name").and_then(Value::as_str) else {
            continue;
        };
        let kind = definition
            .get("type")
            .and_then(Value::as_str)
            .and_then(FieldType::from_value)
            .unwrap_or(FieldType::String);
        let mut field = vec![if definition.get("required") == Some(&Value::Bool(true)) {
            Rule::Required
        } else {
            Rule::Nullable
        }];
        let options: Vec<Value> = crate::php::list(definition.get("options"));
        let has_options = !options.is_empty();
        let numeric = matches!(kind, FieldType::Integer | FieldType::Decimal);
        match kind {
            FieldType::Integer => field.push(Rule::Kind("integer")),
            FieldType::Decimal => field.push(Rule::Kind("numeric")),
            FieldType::Boolean => field.push(Rule::Kind("boolean")),
            FieldType::Date | FieldType::Datetime => field.push(Rule::Kind("date")),
            FieldType::List => field.push(Rule::Kind("array")),
            FieldType::Party => field.push(Rule::Party),
            FieldType::Enum if has_options => {}
            _ => field.push(Rule::Kind("string")),
        }
        if has_options {
            field.push(Rule::In(
                options
                    .iter()
                    .filter(|option| crate::php::is_scalar(option))
                    .filter_map(crate::php::string)
                    .collect(),
            ));
        }
        for rule in crate::php::list(definition.get("rules")) {
            let Some(rule) = rule.as_str().filter(|rule| crate::steps::rule_allowed(rule)) else {
                continue;
            };
            match rule {
                "email" => field.push(Rule::Email),
                "url" => field.push(Rule::Url),
                _ => {
                    let (name, amount) = rule.split_once(':').unwrap_or((rule, "0"));
                    let amount = amount.parse::<u64>().unwrap_or_default();
                    field.push(if name == "max" {
                        Rule::Max(amount)
                    } else {
                        Rule::Min(amount)
                    });
                }
            }
        }
        rules.push((name.to_owned(), field, numeric));
    }
    let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut order = Vec::new();
    for (name, field, numeric) in &rules {
        let messages = check(name, input.get(name), field, *numeric).await?;
        if !messages.is_empty() {
            order.push(name.clone());
            errors.insert(name.clone(), messages);
        }
    }
    if !errors.is_empty() {
        return Err(WorkflowsError::InvalidTriggerInput { errors });
    }
    let mut validated = Map::new();
    for (name, _, _) in &rules {
        if let Some(value) = input.get(name) {
            validated.insert(name.clone(), value.clone());
        }
    }
    Ok(validated)
}

async fn check(name: &str, value: Option<&Value>, rules: &[Rule], numeric: bool) -> Result<Vec<String>> {
    let mut messages = Vec::new();
    let empty = match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => text.trim().is_empty(),
        Some(Value::Array(items)) => items.is_empty(),
        Some(Value::Object(map)) => map.is_empty(),
        _ => false,
    };
    let nullable = rules.iter().any(|rule| matches!(rule, Rule::Nullable));
    for rule in rules {
        if let Rule::Required = rule {
            if empty {
                messages.push(line("The :attribute field is required.", name, &[]));
                return Ok(messages);
            }
            continue;
        }
        let Some(value) = value else {
            continue;
        };
        if matches!(value, Value::String(text) if text.trim().is_empty()) || (nullable && value.is_null()) {
            continue;
        }
        let failed = match rule {
            Rule::Required | Rule::Nullable => None,
            Rule::Kind("integer") => {
                (!is_integer(value)).then(|| line("The :attribute field must be an integer.", name, &[]))
            }
            Rule::Kind("numeric") => {
                (!is_numeric(value)).then(|| line("The :attribute field must be a number.", name, &[]))
            }
            Rule::Kind("boolean") => {
                let ok = matches!(value, Value::Bool(_))
                    || value.as_i64().is_some_and(|number| number == 0 || number == 1)
                    || matches!(value.as_str(), Some("0" | "1"));
                (!ok).then(|| line("The :attribute field must be true or false.", name, &[]))
            }
            Rule::Kind("date") => {
                (!is_date(value)).then(|| line("The :attribute field must be a valid date.", name, &[]))
            }
            Rule::Kind("array") => {
                (!crate::php::is_array(value)).then(|| line("The :attribute field must be an array.", name, &[]))
            }
            Rule::Kind(_) => (!value.is_string()).then(|| line("The :attribute field must be a string.", name, &[])),
            Rule::Party => {
                let found = crate::subjects::subjects().await.user(value).await?;
                found
                    .is_none()
                    .then(|| line("The selected :attribute is invalid.", name, &[]))
            }
            Rule::In(options) => {
                let ok = !crate::php::is_array(value)
                    && crate::php::string(value).is_some_and(|text| options.contains(&text));
                (!ok).then(|| line("The selected :attribute is invalid.", name, &[]))
            }
            Rule::Email => {
                let ok = value.as_str().is_some_and(is_email);
                (!ok).then(|| line("The :attribute field must be a valid email address.", name, &[]))
            }
            Rule::Url => {
                let ok = value
                    .as_str()
                    .is_some_and(|text| URL.as_ref().is_some_and(|regex| regex.is_match(text)));
                (!ok).then(|| line("The :attribute field must be a valid URL.", name, &[]))
            }
            #[allow(clippy::cast_precision_loss)]
            Rule::Max(max) => (size(value, numeric && is_numeric(value)) > *max as f64).then(|| {
                let template = match (numeric, kind_of(rules)) {
                    (true, _) => "The :attribute field must not be greater than :max.",
                    (false, "array") => "The :attribute field must not have more than :max items.",
                    _ => "The :attribute field must not be greater than :max characters.",
                };
                line(template, name, &[("max", max.to_string())])
            }),
            #[allow(clippy::cast_precision_loss)]
            Rule::Min(min) => (size(value, numeric && is_numeric(value)) < *min as f64).then(|| {
                let template = match (numeric, kind_of(rules)) {
                    (true, _) => "The :attribute field must be at least :min.",
                    (false, "array") => "The :attribute field must have at least :min items.",
                    _ => "The :attribute field must be at least :min characters.",
                };
                line(template, name, &[("min", min.to_string())])
            }),
        };
        if let Some(message) = failed {
            messages.push(message);
        }
    }
    Ok(messages)
}

/// The PHP twin's validator, pinned by `trigger-inputs.json`.
#[cfg(test)]
mod tests {
    use serde_json::{Map, Value};

    use crate::error::WorkflowsError;

    #[test]
    fn validation_matches_the_php_twin() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/goldens/contract/trigger-inputs.json"
        );
        let golden: Value = serde_json::from_str(&std::fs::read_to_string(path).expect("golden")).expect("json");
        let runtime = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
        let vectors = golden["vectors"].as_array().expect("vectors");
        assert_eq!(vectors.len(), 14);
        for vector in vectors {
            let input: Map<String, Value> = vector["input"].as_object().cloned().unwrap_or_default();
            let actual = match runtime.block_on(super::validate(&golden["trigger"], &input)) {
                Ok(validated) => (Value::Object(validated), Value::Null),
                Err(WorkflowsError::InvalidTriggerInput { errors }) => {
                    (Value::Null, serde_json::to_value(errors).expect("errors"))
                }
                Err(other) => panic!("{other}"),
            };
            assert_eq!(
                actual,
                (vector["validated"].clone(), vector["errors"].clone()),
                "{}",
                vector["input"]
            );
        }
    }
}
