use super::*;

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum WakeField {
    Senders,
    Threads,
    Tags,
    Untagged,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    #[serde(default, deserialize_with = "present")]
    occasions: Option<Vec<Occasion>>,
    #[serde(default, deserialize_with = "present")]
    max_bytes: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    templates: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    fields: Option<Vec<WakeField>>,
    #[serde(default, deserialize_with = "present")]
    senders: Option<Vec<i64>>,
    #[serde(default, deserialize_with = "present")]
    threads: Option<Vec<i64>>,
    #[serde(default, deserialize_with = "present")]
    tags: Option<Vec<String>>,
    #[serde(default)]
    allow_clear: bool,
}

impl Limits {
    fn has_guidance_limits(&self) -> bool {
        self.occasions.is_some() || self.max_bytes.is_some() || self.templates.is_some()
    }

    fn has_wake_limits(&self) -> bool {
        self.fields.is_some()
            || self.senders.is_some()
            || self.threads.is_some()
            || self.tags.is_some()
    }

    fn allows_field(&self, field: WakeField) -> bool {
        self.fields
            .as_ref()
            .is_none_or(|fields| fields.contains(&field))
    }

    fn covers(&self, child: &Self) -> bool {
        (!child.allow_clear || self.allow_clear)
            && preserves(&self.occasions, &child.occasions)
            && self
                .max_bytes
                .is_none_or(|max| child.max_bytes.is_some_and(|cap| cap <= max))
            && preserves(&self.templates, &child.templates)
            && preserves(&self.fields, &child.fields)
            && (!child.allows_field(WakeField::Senders) || preserves(&self.senders, &child.senders))
            && (!child.allows_field(WakeField::Threads) || preserves(&self.threads, &child.threads))
            && (!child.allows_field(WakeField::Tags) || preserves(&self.tags, &child.tags))
    }

    fn allows_guidance(&self, old: Option<&Guidance>, new: Option<&Guidance>) -> bool {
        let old_occasions = old.map_or(&[][..], |g| g.occasions.as_slice());
        let new_occasions = new.map_or(&[][..], |g| g.occasions.as_slice());
        let text_changed = old.map(|g| g.text.as_str()) != new.map(|g| g.text.as_str());
        self.occasions.as_ref().is_none_or(|allowed| {
            old_occasions
                .iter()
                .filter(|o| text_changed || !new_occasions.contains(o))
                .chain(new_occasions.iter().filter(|o| !old_occasions.contains(o)))
                .all(|o| allowed.contains(o))
        }) && [old, new].into_iter().flatten().all(|g| {
            self.max_bytes
                .is_none_or(|max| g.text.len() <= max as usize)
                && self
                    .templates
                    .as_ref()
                    .is_none_or(|templates| templates.contains(&g.text))
        })
    }

    fn allows_wake(&self, old: Option<&Filter>, new: Option<&Filter>) -> bool {
        let defaults = Filter::default();
        let previous = old.unwrap_or(&defaults);
        let next = new.unwrap_or(&defaults);
        let untagged_changed = previous.untagged != next.untagged
            || previous.accepts_untagged() != next.accepts_untagged();
        (!untagged_changed || self.allows_field(WakeField::Untagged))
            && self.allows_wake_list(
                WakeField::Senders,
                &self.senders,
                &previous.senders,
                &next.senders,
            )
            && self.allows_wake_list(
                WakeField::Threads,
                &self.threads,
                &previous.threads,
                &next.threads,
            )
            && self.allows_wake_list(WakeField::Tags, &self.tags, &previous.tags, &next.tags)
    }

    fn allows_wake_list<T: PartialEq>(
        &self,
        field: WakeField,
        limit: &Option<Vec<T>>,
        old: &[T],
        new: &[T],
    ) -> bool {
        same_members(old, new)
            || (self.allows_field(field)
                && limit.as_ref().is_none_or(|allowed| {
                    // An empty filter list matches every value. A constrained grant can
                    // narrow that default, but cannot restore it or remove a forbidden value.
                    !new.is_empty() && subset(old, allowed) && subset(new, allowed)
                }))
    }
}

fn subset<T: PartialEq>(list: &[T], values: &[T]) -> bool {
    list.iter().all(|item| values.contains(item))
}

pub(super) fn same_members<T: PartialEq>(old: &[T], new: &[T]) -> bool {
    old.len() == new.len() && subset(old, new)
}

fn preserves<T: PartialEq>(parent: &Option<Vec<T>>, child: &Option<Vec<T>>) -> bool {
    parent
        .as_ref()
        .is_none_or(|allowed| child.as_ref().is_some_and(|values| subset(values, allowed)))
}

pub(in crate::app) fn validate_limits(
    db: &Connection,
    project: i64,
    action: &str,
    value: &Value,
) -> R<()> {
    let limits: Limits = decode(value)?;
    match action {
        "initial-guidance" | "edit-guidance" | "self-guidance" if !limits.has_wake_limits() => {
            if let Some(occasions) = &limits.occasions
                && !occasions.is_empty()
            {
                guidance::validate_occasions(occasions)?;
            }
            if limits.max_bytes == Some(0) {
                return Err(bad("max_bytes must be a positive integer"));
            }
            if let Some(templates) = limits.templates {
                let mut seen = std::collections::BTreeSet::new();
                if templates
                    .iter()
                    .any(|text| text.trim().is_empty() || !seen.insert(text))
                {
                    return Err(bad("guidance templates must be distinct nonblank texts"));
                }
            }
        }
        "initial-wake" | "edit-wake" | "self-wake" if !limits.has_guidance_limits() => {
            if let Some(fields) = limits.fields
                && fields
                    .iter()
                    .enumerate()
                    .any(|(index, field)| fields[..index].contains(field))
            {
                return Err(bad("wake fields must be distinct"));
            }
            if let Some(tags) = &limits.tags {
                message_search::validate_tags(tags)?;
            }
            validate_ids(
                db,
                project,
                "agents",
                limits.senders.as_deref().unwrap_or_default(),
            )?;
            validate_ids(
                db,
                project,
                "threads",
                limits.threads.as_deref().unwrap_or_default(),
            )?;
        }
        _ => {
            return Err(bad(
                "limits must match a guidance or wake preference action",
            ));
        }
    }
    Ok(())
}

pub(in crate::app) fn covers_limits(parent: Option<&Value>, child: Option<&Value>) -> bool {
    let unbounded = Limits {
        allow_clear: true,
        ..Limits::default()
    };
    match (
        parent.map(decode::<Limits>).transpose(),
        child.map(decode::<Limits>).transpose(),
    ) {
        (Ok(parent), Ok(child)) => parent
            .as_ref()
            .unwrap_or(&unbounded)
            .covers(child.as_ref().unwrap_or(&unbounded)),
        _ => false,
    }
}

pub(super) fn check_change(
    grants: &[Option<Value>],
    old: Option<&Preference>,
    new: Option<&Preference>,
) -> R<()> {
    for grant in grants {
        let Some(grant) = grant else {
            return Ok(());
        };
        let limit: Limits = decode(grant)?;
        if new.is_none() && !limit.allow_clear {
            continue;
        }
        let allowed = match (old, new) {
            (Some(Preference::Guidance(old)), Some(Preference::Guidance(new))) => {
                limit.allows_guidance(Some(old), Some(new))
            }
            (Some(Preference::Guidance(old)), None) => limit.allows_guidance(Some(old), None),
            (None, Some(Preference::Guidance(new))) => limit.allows_guidance(None, Some(new)),
            (Some(Preference::Wake(old)), Some(Preference::Wake(new))) => {
                limit.allows_wake(Some(old), Some(new))
            }
            (Some(Preference::Wake(old)), None) => limit.allows_wake(Some(old), None),
            (None, Some(Preference::Wake(new))) => limit.allows_wake(None, Some(new)),
            (None, None) => true,
            _ => unreachable!("a preference cannot change kind"),
        };
        if allowed {
            return Ok(());
        }
    }
    Err(Fail(
        403,
        "no preference grant covers the complete change".into(),
    ))
}
