//! The four key settings of the PHP twin, each chosen at build time because a model's field types
//! can't follow runtime config:
//!
//! - `workflows.key_type` (`WORKFLOWS_KEY_TYPE`): the user morphs, `starter_id` (instances),
//!   `publisher_id` (versions) and `requester_id` (dry runs). The `uuid-keys` / `ulid-keys`
//!   feature; [`UserKey`].
//! - `workflows.owner_key_type` (`WORKFLOWS_OWNER_KEY_TYPE`, blank = `key_type`): `owner_id` on
//!   definitions, instances and dry runs. The `uuid-owner-keys` / `ulid-owner-keys` feature;
//!   without one, owners take the user key type, as PHP's blank setting does. [`OwnerKey`].
//! - `workflows.subject_key_type` (`WORKFLOWS_SUBJECT_KEY_TYPE`, blank = `key_type`):
//!   `subject_id` on instances and dry runs. The `uuid-subject-keys` / `ulid-subject-keys`
//!   feature, else the user key type. [`SubjectKey`].
//! - `workflows.primary_key_type` (`WORKFLOWS_PRIMARY_KEY_TYPE`): the eight tables' own ids and
//!   every column pointing at them. The `uuid-ids` / `ulid-ids` feature; [`WorkflowId`].

use package_toolkit_for_rust_laravel::reference::{ModelRef, RefKey};

#[cfg(all(feature = "ulid-keys", feature = "uuid-keys"))]
compile_error!("enable one of the `ulid-keys` and `uuid-keys` features, not both");

#[cfg(all(feature = "ulid-owner-keys", feature = "uuid-owner-keys"))]
compile_error!("enable one of the `ulid-owner-keys` and `uuid-owner-keys` features, not both");

#[cfg(all(feature = "ulid-subject-keys", feature = "uuid-subject-keys"))]
compile_error!("enable one of the `ulid-subject-keys` and `uuid-subject-keys` features, not both");

#[cfg(all(feature = "ulid-ids", feature = "uuid-ids"))]
compile_error!("enable one of the `ulid-ids` and `uuid-ids` features, not both");

// Owners and subjects follow string user keys, but Cargo can't forward that fallback to a bridge
// without clashing with an explicit `*-owner-keys` / `*-subject-keys`: with a bridge on, name the
// owner and subject key type too.
#[cfg(all(
    any(feature = "uuid-keys", feature = "ulid-keys"),
    any(feature = "opening-hours", feature = "webhooks", feature = "notifications"),
    not(any(feature = "uuid-owner-keys", feature = "ulid-owner-keys"))
))]
compile_error!(
    "with `uuid-keys` / `ulid-keys` and the opening-hours, webhooks or notifications bridge, also enable \
     `uuid-owner-keys` or `ulid-owner-keys` (owners follow users, but the bridge must be told)"
);
#[cfg(all(
    any(feature = "uuid-keys", feature = "ulid-keys"),
    any(feature = "lifecycle", feature = "notifications"),
    not(any(feature = "uuid-subject-keys", feature = "ulid-subject-keys"))
))]
compile_error!(
    "with `uuid-keys` / `ulid-keys` and the lifecycle or notifications bridge, also enable \
     `uuid-subject-keys` or `ulid-subject-keys` (subjects follow users, but the bridge must be told)"
);

/// A key type the package stores host or own keys as: `i64`, [`Uuid`](laravel::str::Uuid) or
/// [`Ulid`](laravel::str::Ulid). Each reads only its canonical spellings, so one row never answers to many: an
/// integer as `5` or `"5"` (never `"05"`, `"+5"` or `" 5"`), a UUID lowercase and hyphenated, a
/// ULID in one case (PHP's `HasUlids` stores lower case, `Str::ulid()` prints upper case, and
/// `Str::isUlid` takes both). A ULID is stored, bound and printed lower case, as PHP stores it.
pub trait WorkflowKey: laravel::model::ModelKey + Copy + Ord + Into<RefKey> {
    /// `bigint`, `uuid` or `ulid`.
    const KEY_TYPE: &'static str;

    /// `key` as this type, when it spells one canonically.
    fn from_ref(key: &RefKey) -> Option<Self>;
}

impl WorkflowKey for i64 {
    const KEY_TYPE: &'static str = "bigint";

    fn from_ref(key: &RefKey) -> Option<Self> {
        key.as_int()
    }
}

impl WorkflowKey for laravel::str::Uuid {
    const KEY_TYPE: &'static str = "uuid";

    fn from_ref(key: &RefKey) -> Option<Self> {
        let RefKey::String(text) = key else {
            return None;
        };
        let parsed: Self = text.parse().ok()?;
        (parsed.to_string() == *text).then_some(parsed)
    }
}

impl WorkflowKey for laravel::str::Ulid {
    const KEY_TYPE: &'static str = "ulid";

    fn from_ref(key: &RefKey) -> Option<Self> {
        let RefKey::String(text) = key else {
            return None;
        };
        // Either case, mixed case refused (`Ulid`'s own `FromStr` reads mixed case).
        package_toolkit_for_rust_laravel::ulid::parse_one_case(text)
    }
}

/// A user's key (`starter_id`, `publisher_id`, `requester_id`): an integer, or a UUID / ULID with
/// the `uuid-keys` / `ulid-keys` feature (`WORKFLOWS_KEY_TYPE`).
#[cfg(not(any(feature = "ulid-keys", feature = "uuid-keys")))]
pub type UserKey = i64;
/// A user's key (the `ulid-keys` feature).
#[cfg(feature = "ulid-keys")]
pub type UserKey = laravel::str::Ulid;
/// A user's key (the `uuid-keys` feature).
#[cfg(feature = "uuid-keys")]
pub type UserKey = laravel::str::Uuid;

/// An owner's key (`owner_id`): the user key type, or a UUID / ULID with the `uuid-owner-keys` /
/// `ulid-owner-keys` feature (`WORKFLOWS_OWNER_KEY_TYPE`).
#[cfg(not(any(feature = "ulid-owner-keys", feature = "uuid-owner-keys")))]
pub type OwnerKey = UserKey;
/// An owner's key (the `ulid-owner-keys` feature).
#[cfg(feature = "ulid-owner-keys")]
pub type OwnerKey = laravel::str::Ulid;
/// An owner's key (the `uuid-owner-keys` feature).
#[cfg(feature = "uuid-owner-keys")]
pub type OwnerKey = laravel::str::Uuid;

/// A subject's key (`subject_id`): the user key type, or a UUID / ULID with the
/// `uuid-subject-keys` / `ulid-subject-keys` feature (`WORKFLOWS_SUBJECT_KEY_TYPE`).
#[cfg(not(any(feature = "ulid-subject-keys", feature = "uuid-subject-keys")))]
pub type SubjectKey = UserKey;
/// A subject's key (the `ulid-subject-keys` feature).
#[cfg(feature = "ulid-subject-keys")]
pub type SubjectKey = laravel::str::Ulid;
/// A subject's key (the `uuid-subject-keys` feature).
#[cfg(feature = "uuid-subject-keys")]
pub type SubjectKey = laravel::str::Uuid;

/// The key of the package's own rows and every column pointing at one: an auto-incrementing
/// integer, or a ULID / version 7 UUID with the `ulid-ids` / `uuid-ids` feature
/// (`WORKFLOWS_PRIMARY_KEY_TYPE`).
#[cfg(not(any(feature = "ulid-ids", feature = "uuid-ids")))]
pub type WorkflowId = i64;
/// The key of the package's own rows (the `ulid-ids` feature).
#[cfg(feature = "ulid-ids")]
pub type WorkflowId = laravel::str::Ulid;
/// The key of the package's own rows (the `uuid-ids` feature).
#[cfg(feature = "uuid-ids")]
pub type WorkflowId = laravel::str::Uuid;

/// The id of a row that was never stored, such as one [`WorkflowsFake`](crate::WorkflowsFake) hands
/// back: `0`, the nil UUID or the all-zero ULID. No database row has it.
#[must_use]
pub fn unsaved_id() -> WorkflowId {
    #[cfg(not(any(feature = "ulid-ids", feature = "uuid-ids")))]
    {
        0
    }
    #[cfg(feature = "uuid-ids")]
    {
        laravel::str::Uuid::nil()
    }
    #[cfg(feature = "ulid-ids")]
    {
        package_toolkit_for_rust_laravel::ulid::nil()
    }
}

/// The user key type this build stores (`bigint`, `uuid` or `ulid`): what `WORKFLOWS_KEY_TYPE`
/// must say.
#[must_use]
pub const fn key_type() -> &'static str {
    UserKey::KEY_TYPE
}

/// The owner key type this build stores: what `WORKFLOWS_OWNER_KEY_TYPE` (blank:
/// `WORKFLOWS_KEY_TYPE`) must say.
#[must_use]
pub const fn owner_key_type() -> &'static str {
    OwnerKey::KEY_TYPE
}

/// The subject key type this build stores: what `WORKFLOWS_SUBJECT_KEY_TYPE` (blank:
/// `WORKFLOWS_KEY_TYPE`) must say.
#[must_use]
pub const fn subject_key_type() -> &'static str {
    SubjectKey::KEY_TYPE
}

/// The id type this build stores for the package's own rows: what `WORKFLOWS_PRIMARY_KEY_TYPE`
/// must say.
#[must_use]
pub const fn primary_key_type() -> &'static str {
    WorkflowId::KEY_TYPE
}

/// The key type of a host role (`user`, `owner`, `subject`).
#[must_use]
pub(crate) fn key_type_for(role: &str) -> &'static str {
    match role {
        "owner" => owner_key_type(),
        "subject" => subject_key_type(),
        _ => key_type(),
    }
}

/// The user key of a reference, canonical spellings only.
pub(crate) fn user(reference: &ModelRef) -> Option<UserKey> {
    UserKey::from_ref(&reference.id)
}

/// The owner key of a reference, canonical spellings only.
pub(crate) fn owner(reference: &ModelRef) -> Option<OwnerKey> {
    OwnerKey::from_ref(&reference.id)
}

/// The subject key of a reference, canonical spellings only.
pub(crate) fn subject(reference: &ModelRef) -> Option<SubjectKey> {
    SubjectKey::from_ref(&reference.id)
}

/// Whether the key of a `role` reference fits that role's key type.
pub(crate) fn fits(role: &str, reference: &ModelRef) -> bool {
    match role {
        "owner" => owner(reference).is_some(),
        "subject" => subject(reference).is_some(),
        _ => user(reference).is_some(),
    }
}

/// A package id named in text (a route segment, a signal key, a stored JSON value), canonical
/// spellings only.
pub(crate) fn id_text(text: &str) -> Option<WorkflowId> {
    let key = match crate::subjects::int_key(text) {
        Some(int) => RefKey::Int(int),
        None => RefKey::String(text.to_owned()),
    };
    WorkflowId::from_ref(&key)
}

/// A package id stored in JSON: a number, or its text.
pub(crate) fn id_value(value: &serde_json::Value) -> Option<WorkflowId> {
    match value {
        serde_json::Value::Number(number) => WorkflowId::from_ref(&RefKey::Int(number.as_i64()?)),
        serde_json::Value::String(text) => id_text(text),
        _ => None,
    }
}

/// Fails when a keyset page holds a key at or before the walk's cursor `after`: the next page
/// would repeat this one forever. ULID keys are bound lower case, as PHP's `HasUlids` stores them;
/// in a table that mixes cases (rows an older build wrote upper case) the cases sort apart, so the
/// guard stays against a cursor that doesn't move.
pub(crate) fn advanced<'a, K: PartialOrd + std::fmt::Display + 'a>(
    table: &str,
    after: Option<&K>,
    page: impl IntoIterator<Item = &'a K>,
) -> crate::error::Result<()> {
    match after {
        Some(after) if page.into_iter().any(|key| key <= after) => Err(crate::error::WorkflowsError::usage(format!(
            "Paging [{table}] stopped: the keys did not move past [{after}]. ULID keys must be stored lower case."
        ))),
        _ => Ok(()),
    }
}

/// Sets a new package row's id in a string-id build, before the insert: a key above every key
/// this process minted before, as PHP's `HasUuids` / `HasUlids` mint them. Laravel Rust's own UUID
/// v7 / ULID put keys of one millisecond in random order, and the engine reads step runs, waits
/// and instances in key order. An integer build leaves the id to the database.
#[allow(clippy::unused_async)] // the hook's signature
pub(crate) async fn mint<M: laravel::model::Model>(
    draft: &mut laravel::model::Draft<M>,
    column: laravel::model::Column<M, WorkflowId>,
) -> laravel::Result<()> {
    #[cfg(any(feature = "ulid-ids", feature = "uuid-ids"))]
    if draft.get(column).is_none() {
        draft.set(column, next_id());
    }
    #[cfg(not(any(feature = "ulid-ids", feature = "uuid-ids")))]
    let _ = (draft, column);
    Ok(())
}

/// The next string id: a fresh one, or the last one plus one when the fresh one doesn't sort
/// above it (the same millisecond).
#[cfg(any(feature = "ulid-ids", feature = "uuid-ids"))]
fn next_id() -> WorkflowId {
    static LAST: std::sync::Mutex<Option<WorkflowId>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    #[cfg(feature = "ulid-ids")]
    let fresh = laravel::str::ulid();
    #[cfg(feature = "uuid-ids")]
    let fresh = laravel::str::uuid7();
    let next = match *last {
        Some(previous) if fresh <= previous => after(previous).unwrap_or(fresh),
        _ => fresh,
    };
    *last = Some(next);
    next
}

/// The ULID right after `id` (`None` past the millisecond's last one).
#[cfg(feature = "ulid-ids")]
fn after(id: WorkflowId) -> Option<WorkflowId> {
    ::ulid::Ulid::from(id).increment().ok().map(laravel::str::Ulid::from)
}

/// The version 7 UUID right after `id`, counting up its random bits (`None` past the
/// millisecond's last one).
#[cfg(feature = "uuid-ids")]
fn after(id: WorkflowId) -> Option<WorkflowId> {
    const RAND_B: u128 = (1 << 62) - 1;
    const RAND_A: u128 = 0xFFF << 64;
    let value = id.as_u128();
    if value & RAND_B < RAND_B {
        return Some(laravel::str::Uuid::from_u128(value + 1));
    }
    if value & RAND_A < RAND_A {
        return Some(laravel::str::Uuid::from_u128((value & !RAND_B) + (1 << 64)));
    }
    None
}

/// A host morph pair `{name}_type` + `{name}_id`, nullable and indexed, typed as `K` (the PHP
/// `morphKey($name, $type, nullable: true)`).
pub(crate) fn morph<K: WorkflowKey>(table: &mut laravel::db::schema::Blueprint, name: &str) {
    match K::KEY_TYPE {
        "uuid" => table.nullable_uuid_morphs(name),
        "ulid" => table.nullable_ulid_morphs(name),
        _ => table.nullable_morphs(name),
    }
}

/// A table's own `id` (the PHP `match ($primary)`): an auto-incrementing key, or a UUID / ULID
/// column with its primary index as its own command, so a self-reference (instances) finds it on
/// PostgreSQL.
pub(crate) fn primary(table: &mut laravel::db::schema::Blueprint) {
    #[cfg(not(any(feature = "ulid-ids", feature = "uuid-ids")))]
    table.id();
    #[cfg(feature = "uuid-ids")]
    {
        table.uuid("id");
        table.primary("id");
    }
    #[cfg(feature = "ulid-ids")]
    {
        table.ulid("id");
        table.primary("id");
    }
}

/// A column pointing at a package row, typed like the ids (the PHP `ownerKey($name, $primary)`).
/// The caller adds `nullable()` and the index.
pub(crate) fn id_column<'a>(
    table: &'a mut laravel::db::schema::Blueprint,
    name: &str,
) -> &'a mut laravel::db::schema::ColumnDefinition {
    #[cfg(not(any(feature = "ulid-ids", feature = "uuid-ids")))]
    return table.big_integer(name).unsigned();
    #[cfg(feature = "uuid-ids")]
    return table.uuid(name);
    #[cfg(feature = "ulid-ids")]
    return table.ulid(name);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_keys_are_canonical() {
        assert_eq!(i64::from_ref(&RefKey::Int(7)), Some(7));
        assert_eq!(i64::from_ref(&RefKey::String("7".into())), Some(7));
        for spelling in ["05", "+5", " 5", "-5", "abc", "9223372036854775808"] {
            assert_eq!(i64::from_ref(&RefKey::String(spelling.into())), None, "{spelling}");
        }
    }

    #[test]
    fn uuid_keys_are_lowercase_and_hyphenated() {
        let spelled = "0193b6a2-6f1e-7c3a-9d2b-4c5e6f708192";
        let parsed = laravel::str::Uuid::from_ref(&RefKey::String(spelled.into()));
        assert_eq!(parsed.map(|id| id.to_string()).as_deref(), Some(spelled));
        assert_eq!(
            laravel::str::Uuid::from_ref(&RefKey::String(spelled.to_uppercase())),
            None
        );
        assert_eq!(
            laravel::str::Uuid::from_ref(&RefKey::String(spelled.replace('-', ""))),
            None
        );
        assert_eq!(laravel::str::Uuid::from_ref(&RefKey::Int(5)), None);
    }

    #[test]
    fn ulid_keys_take_one_case_and_print_lower_case() {
        let spelled = "01HZY3M5Q8V2N4K6R9T0W1X2Y3";
        let upper = laravel::str::Ulid::from_ref(&RefKey::String(spelled.into()));
        assert_eq!(
            upper.map(|id| id.to_string()).as_deref(),
            Some("01hzy3m5q8v2n4k6r9t0w1x2y3")
        );
        assert_eq!(
            laravel::str::Ulid::from_ref(&RefKey::String(spelled.to_lowercase())),
            upper
        );
        assert_eq!(
            laravel::str::Ulid::from_ref(&RefKey::String("01HZY3M5Q8V2N4K6R9T0w1x2y3".into())),
            None
        );
        assert_eq!(laravel::str::Ulid::from_ref(&RefKey::Int(5)), None);
    }

    #[test]
    fn a_page_that_does_not_move_past_the_cursor_stops_the_walk() {
        assert!(advanced("workflow_instances", None, [&5_i64]).is_ok());
        assert!(advanced("workflow_instances", Some(&5_i64), [&6_i64, &7]).is_ok());
        let stuck = advanced("workflow_instances", Some(&5_i64), [&6_i64, &5])
            .err()
            .map(|error| error.to_string());
        assert!(stuck.is_some_and(|message| message.contains("did not move past [5]")));
    }

    #[cfg(any(feature = "ulid-ids", feature = "uuid-ids"))]
    #[test]
    fn minted_ids_keep_creation_order() {
        let ids: Vec<WorkflowId> = (0..2000).map(|_| next_id()).collect();
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        #[cfg(feature = "uuid-ids")]
        {
            let id = laravel::str::uuid7();
            let next = after(id).map(|next| (next.get_version_num(), next.as_u128() - id.as_u128()));
            assert_eq!(next, Some((7, 1)));
            let full = laravel::str::Uuid::from_u128(id.as_u128() | ((1 << 62) - 1));
            assert!(after(full).is_some_and(|next| next > full && next.get_version_num() == 7));
            let last = laravel::str::Uuid::from_u128(id.as_u128() | ((1 << 62) - 1) | (0xFFF << 64));
            assert_eq!(after(last), None);
        }
    }

    #[test]
    fn the_key_types_name_the_build() {
        for key_type in [key_type(), owner_key_type(), subject_key_type(), primary_key_type()] {
            assert!(matches!(key_type, "bigint" | "uuid" | "ulid"));
        }
        assert_eq!(key_type_for("owner"), owner_key_type());
        assert_eq!(key_type_for("subject"), subject_key_type());
        assert_eq!(key_type_for("user"), key_type());
        assert!(id_text("not a key").is_none());
    }
}
