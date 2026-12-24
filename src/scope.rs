//! Scopes: the kinds of access a Grant has (ADR-0011, which supersedes
//! ADR-0010's two Scopes). Shared by the OAuth layer (requested at
//! `/authorize`, chosen on Consent, returned by `/token`), the vault (stored
//! with the Grant) and the MCP layer (which tools a caller sees and may call).

use std::fmt;

/// One kind of access, nested: `read` ⊂ `draft` ⊂ `write`. `read` is always
/// granted; the level above it is chosen by the user on the Consent screen,
/// and changing it means a new Grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// Every tool that only fetches data.
    Read,
    /// `read` plus writing Drafts: nothing that others can see happens in the
    /// user's name.
    Draft,
    /// Every tool that changes anything in Telegram, in any Chat a tool can
    /// name, Drafts included.
    Write,
}

/// Scope names of before ADR-0010 that are no Scope now. Asked for at
/// `/authorize` they mean `write`; stored with a Grant that has no `draft`
/// they make it read-only and [`Scopes::predates_write`].
const LEGACY_WRITE: [&str; 2] = ["send", "organize"];

impl Scope {
    /// Every Scope, in canonical order: the order of `scopes_supported`.
    pub const ALL: [Scope; 3] = [Scope::Read, Scope::Draft, Scope::Write];

    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Read => "read",
            Scope::Draft => "draft",
            Scope::Write => "write",
        }
    }

    /// The Scope named exactly `name` (OAuth scope tokens are case-sensitive).
    /// The legacy names are not Scopes: see [`Scopes::parse_request`].
    pub fn parse(name: &str) -> Option<Scope> {
        Scope::ALL.into_iter().find(|scope| scope.as_str() == name)
    }

    fn bit(self) -> u8 {
        1 << (self as u8)
    }

    /// This Scope's bit and the bits of every Scope below it.
    fn bits_up_to(self) -> u8 {
        (self.bit() << 1) - 1
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `TG_MCP_WRITES` (#152, ADR-0011): how far up the operator lets Grants go.
/// Below `on` the stored Grants keep their Scopes; they work at the lower
/// level only while the switch stays there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Writes {
    /// Every Scope.
    #[default]
    On,
    /// `read` and `draft`: nothing is ever sent.
    Drafts,
    /// `read` only: nothing is written to Telegram, Drafts included.
    Off,
}

impl Writes {
    pub fn as_str(self) -> &'static str {
        match self {
            Writes::On => "on",
            Writes::Drafts => "drafts",
            Writes::Off => "off",
        }
    }

    /// The value of `TG_MCP_WRITES`, exactly: `on`, `drafts` or `off`.
    pub fn parse(value: &str) -> Option<Writes> {
        [Writes::On, Writes::Drafts, Writes::Off]
            .into_iter()
            .find(|w| w.as_str() == value)
    }

    /// The highest Scope a Grant may use.
    pub fn ceiling(self) -> Scope {
        match self {
            Writes::On => Scope::Write,
            Writes::Drafts => Scope::Draft,
            Writes::Off => Scope::Read,
        }
    }

    /// The Scopes this server has, in canonical order: `scopes_supported`,
    /// and the levels Consent offers.
    pub fn levels(self) -> impl Iterator<Item = Scope> {
        Scope::ALL.into_iter().filter(move |s| *s <= self.ceiling())
    }

    /// `scopes` as a new Grant may get them here: anything above the
    /// ceiling comes down to it (`write` asked for under `drafts` gets `draft`).
    pub fn cap(self, scopes: Scopes) -> Scopes {
        Scopes::up_to(scopes.level().min(self.ceiling()))
    }
}

impl fmt::Display for Writes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A set of Scopes that always contains [`Scope::Read`] and, with a Scope,
/// every Scope below it. Displays as an OAuth `scope` value, space-separated
/// in canonical order: `read`, `read draft` or `read write` (`write` implies
/// `draft` and doesn't list it).
///
/// A set may also carry marks, which are not Scopes and never displayed;
/// they only change what a refused tool and the `instructions` say: a Grant
/// [predating write](Scopes::predates_write), or a server whose operator
/// [turned writing off](Scopes::writes_off) or [allows Drafts
/// only](Scopes::drafts_only_by_operator).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Scopes(u8);

/// The mark of a Grant that predates `write`; above every Scope's bit.
const PREDATES_WRITE: u8 = 1 << 7;
/// The mark of a Grant on a server whose operator turned writing off.
const WRITES_OFF: u8 = 1 << 6;
/// The mark of a Grant on a server whose operator allows Drafts only.
const DRAFTS_ONLY: u8 = 1 << 5;
/// Every Scope's bit.
const SCOPE_BITS: u8 = (1 << Scope::ALL.len()) - 1;
// The marks sit above every Scope's bit, and the bits follow the order of `ALL`.
const _: () = assert!(SCOPE_BITS & (PREDATES_WRITE | WRITES_OFF | DRAFTS_ONLY) == 0);
const _: () = assert!(Scope::Read as u8 == 0 && Scope::Draft as u8 == 1 && Scope::Write as u8 == 2);

/// Longest `scope` value `/authorize` accepts: every name once, with room for
/// repeats, never a reason to parse kilobytes.
pub const MAX_SCOPE_PARAM_LEN: usize = 256;

/// A requested `scope` value names a Scope this server doesn't have, or is too long.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown scope")]
pub struct UnknownScope;

impl Scopes {
    /// `read` alone: what every Grant has, and all a Grant from before Scopes has.
    pub const READ_ONLY: Scopes = Scopes(1);

    /// `read draft`.
    pub const READ_DRAFT: Scopes = Scopes(1 | 2);

    /// `read write` (and `draft`, which `write` implies).
    pub const READ_WRITE: Scopes = Scopes(1 | 2 | 4);

    /// `level` and every Scope below it.
    pub fn up_to(level: Scope) -> Scopes {
        Scopes(level.bits_up_to())
    }

    /// These Scopes plus `scope` (and every Scope below it). Adding `draft`
    /// or `write` drops the predating mark.
    pub fn with(self, scope: Scope) -> Scopes {
        let scopes = Scopes(self.0 | scope.bits_up_to());
        if scope > Scope::Read {
            Scopes(scopes.0 & !PREDATES_WRITE)
        } else {
            scopes
        }
    }

    /// Whether `scope` is in the set: a Scope is met by its own level or any above it.
    pub fn contains(self, scope: Scope) -> bool {
        self.0 & scope.bit() != 0
    }

    /// The highest Scope in the set.
    pub fn level(self) -> Scope {
        Scope::ALL
            .into_iter()
            .rev()
            .find(|s| self.contains(*s))
            .unwrap_or(Scope::Read)
    }

    /// As granted: `read`, then the level if it is above `read`.
    pub fn iter(self) -> impl Iterator<Item = Scope> {
        let level = self.level();
        std::iter::once(Scope::Read).chain((level > Scope::Read).then_some(level))
    }

    /// Whether `write` is in the set.
    pub fn writes(self) -> bool {
        self.contains(Scope::Write)
    }

    /// Read-only because the Grant was stored with `send` or `organize` (and
    /// no `draft`) before `write` existed: connecting again gets writes back.
    pub fn predates_write(self) -> bool {
        self.0 & PREDATES_WRITE != 0
    }

    /// These Scopes while the operator's switch is at `writes`: nothing above
    /// its ceiling, marked so a refused tool and the `instructions` say why.
    /// The stored Grant keeps its Scopes: with the switch back on, it writes again.
    pub fn under(self, writes: Writes) -> Scopes {
        let kept = self.0 & !SCOPE_BITS & !(WRITES_OFF | DRAFTS_ONLY);
        let level = self.level().min(writes.ceiling());
        let mark = match writes {
            Writes::On => 0,
            Writes::Drafts => DRAFTS_ONLY,
            Writes::Off => WRITES_OFF,
        };
        Scopes(kept | level.bits_up_to() | mark)
    }

    /// Read-only because the server's operator turned writing off.
    pub fn writes_off(self) -> bool {
        self.0 & WRITES_OFF != 0
    }

    /// At most `draft` because the server's operator allows Drafts only.
    pub fn drafts_only_by_operator(self) -> bool {
        self.0 & DRAFTS_ONLY != 0
    }

    /// An OAuth `scope` request value (space-separated, RFC 6749 §3.3). Missing or
    /// empty means `read`; `read` is added either way. `send` and `organize`
    /// ask for `write` (a client may have cached old metadata). An unknown
    /// name fails the whole request.
    pub fn parse_request(value: Option<&str>) -> Result<Scopes, UnknownScope> {
        let value = value.unwrap_or_default();
        if value.len() > MAX_SCOPE_PARAM_LEN {
            return Err(UnknownScope);
        }
        value.split(' ').filter(|name| !name.is_empty()).try_fold(
            Scopes::READ_ONLY,
            |scopes, name| match Scope::parse(name) {
                Some(scope) => Ok(scopes.with(scope)),
                None if LEGACY_WRITE.contains(&name) => Ok(scopes.with(Scope::Write)),
                None => Err(UnknownScope),
            },
        )
    }

    /// The Scopes stored with a Grant, no migration. A name this build doesn't
    /// know (written by a newer one) is left out: that only ever takes access
    /// away. `draft`, stored alone or with the legacy names before 0.5.0, is
    /// `draft`: less than such a Grant had, never more. The legacy names grant
    /// nothing (a Send allow-list of three Chats never becomes every Chat);
    /// without `draft` they mark the set as predating `write`.
    pub fn from_stored(value: &str) -> Scopes {
        let names = || value.split(' ');
        let scopes: Scopes = names().filter_map(Scope::parse).collect();
        if scopes.level() == Scope::Read && names().any(|name| LEGACY_WRITE.contains(&name)) {
            Scopes(scopes.0 | PREDATES_WRITE)
        } else {
            scopes
        }
    }
}

impl Default for Scopes {
    fn default() -> Self {
        Scopes::READ_ONLY
    }
}

impl FromIterator<Scope> for Scopes {
    fn from_iter<I: IntoIterator<Item = Scope>>(iter: I) -> Self {
        iter.into_iter().fold(Scopes::READ_ONLY, Scopes::with)
    }
}

impl fmt::Display for Scopes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, scope) in self.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            f.write_str(scope.as_str())?;
        }
        Ok(())
    }
}

impl fmt::Debug for Scopes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Scopes({self}")?;
        if self.predates_write() {
            f.write_str(", predates write")?;
        }
        if self.writes_off() {
            f.write_str(", writes off")?;
        }
        if self.drafts_only_by_operator() {
            f.write_str(", drafts only")?;
        }
        f.write_str(")")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_is_always_there_and_first_and_each_level_holds_those_below() {
        assert_eq!(Scopes::READ_ONLY.to_string(), "read");
        assert_eq!(Scopes::default(), Scopes::READ_ONLY);
        let write = Scopes::READ_ONLY.with(Scope::Write);
        assert_eq!(write, Scopes::READ_WRITE);
        assert_eq!(write.to_string(), "read write");
        assert!(write.contains(Scope::Read) && write.contains(Scope::Draft));
        assert!(write.writes());
        let draft = Scopes::READ_ONLY.with(Scope::Draft);
        assert_eq!(draft, Scopes::READ_DRAFT);
        assert_eq!(draft.to_string(), "read draft");
        assert!(draft.contains(Scope::Draft) && !draft.writes());
        assert_eq!(draft.with(Scope::Write), Scopes::READ_WRITE);
        assert!(!Scopes::READ_ONLY.contains(Scope::Draft));
        for (scopes, level) in [
            (Scopes::READ_ONLY, Scope::Read),
            (Scopes::READ_DRAFT, Scope::Draft),
            (Scopes::READ_WRITE, Scope::Write),
        ] {
            assert_eq!(scopes.level(), level);
            assert_eq!(Scopes::up_to(level), scopes);
            assert!(!scopes.predates_write());
        }
    }

    #[test]
    fn requests_parse_into_canonical_sets() {
        for (value, expected) in [
            (None, "read"),
            (Some(""), "read"),
            (Some("read"), "read"),
            (Some("draft"), "read draft"),
            (Some("read draft"), "read draft"),
            (Some("write"), "read write"),
            (Some("draft write"), "read write"),
            (Some("write read  write"), "read write"),
            // Legacy names, from clients with cached metadata, ask for `write`.
            (Some("read send"), "read write"),
            (Some("organize"), "read write"),
            (Some("organize send draft read"), "read write"),
        ] {
            let scopes = Scopes::parse_request(value).unwrap();
            assert_eq!(scopes.to_string(), expected, "{value:?}");
            assert!(!scopes.predates_write(), "{value:?}");
        }
    }

    #[test]
    fn unknown_or_oversized_requests_fail_whole() {
        for value in [
            "teleport",
            "read teleport",
            "READ",
            "Write",
            "Draft",
            "read\twrite",
            "read,write",
        ] {
            assert_eq!(
                Scopes::parse_request(Some(value)),
                Err(UnknownScope),
                "{value:?}"
            );
        }
        let long = "read ".repeat(MAX_SCOPE_PARAM_LEN / 5 + 1);
        assert_eq!(Scopes::parse_request(Some(&long)), Err(UnknownScope));
    }

    #[test]
    fn stored_values_round_trip_and_unknown_names_take_nothing() {
        for scopes in [Scopes::READ_ONLY, Scopes::READ_DRAFT, Scopes::READ_WRITE] {
            assert_eq!(Scopes::from_stored(&scopes.to_string()), scopes);
        }
        assert_eq!(Scopes::from_stored("read teleport"), Scopes::READ_ONLY);
        assert_eq!(
            Scopes::from_stored("read write teleport"),
            Scopes::READ_WRITE
        );
        assert_eq!(Scopes::from_stored(""), Scopes::READ_ONLY);
    }

    #[test]
    fn a_grant_stored_with_draft_before_0_5_0_comes_back_as_draft() {
        for stored in [
            "read draft",
            "read draft send",
            "read draft organize",
            "read draft send organize",
        ] {
            let scopes = Scopes::from_stored(stored);
            assert_eq!(scopes, Scopes::READ_DRAFT, "{stored}");
            assert!(!scopes.writes(), "{stored}: less than it had, never more");
            assert!(!scopes.predates_write(), "{stored}");
            // What a token response or a refresh says.
            assert_eq!(scopes.to_string(), "read draft", "{stored}");
        }
        // Never written by us, but `write` wins over a legacy name.
        assert_eq!(Scopes::from_stored("read draft write"), Scopes::READ_WRITE);
    }

    #[test]
    fn a_grant_stored_with_send_or_organize_but_no_draft_is_read_only_and_predates_write() {
        for stored in ["read send", "read organize", "read send organize"] {
            let scopes = Scopes::from_stored(stored);
            assert!(!scopes.contains(Scope::Draft), "{stored}");
            assert!(scopes.predates_write(), "{stored}");
            assert_eq!(scopes.to_string(), "read", "{stored}");
        }
        assert!(!Scopes::from_stored("read").predates_write());
    }

    #[test]
    fn writes_off_leaves_read_and_says_why() {
        for scopes in [
            Scopes::READ_WRITE,
            Scopes::READ_DRAFT,
            Scopes::READ_ONLY,
            Scopes::from_stored("read send"),
        ] {
            let off = scopes.under(Writes::Off);
            assert_eq!(off.level(), Scope::Read, "{scopes:?}");
            assert!(off.writes_off(), "{scopes:?}");
            assert!(!off.drafts_only_by_operator(), "{scopes:?}");
            assert_eq!(off.to_string(), "read");
        }
        assert!(!Scopes::READ_WRITE.writes_off());
    }

    #[test]
    fn drafts_only_brings_write_down_to_draft_and_says_why() {
        for (scopes, level) in [
            (Scopes::READ_WRITE, Scope::Draft),
            (Scopes::READ_DRAFT, Scope::Draft),
            (Scopes::READ_ONLY, Scope::Read),
        ] {
            let drafts = scopes.under(Writes::Drafts);
            assert_eq!(drafts.level(), level, "{scopes:?}");
            assert!(drafts.drafts_only_by_operator(), "{scopes:?}");
            assert!(!drafts.writes_off(), "{scopes:?}");
        }
        assert_eq!(Scopes::READ_WRITE.under(Writes::On), Scopes::READ_WRITE);
        assert!(
            Scopes::from_stored("read send")
                .under(Writes::Drafts)
                .predates_write()
        );
    }

    #[test]
    fn the_switch_reads_on_drafts_or_off_and_caps_what_a_grant_gets() {
        assert_eq!(Writes::default(), Writes::On);
        for writes in [Writes::On, Writes::Drafts, Writes::Off] {
            assert_eq!(Writes::parse(writes.as_str()), Some(writes));
        }
        assert_eq!(Writes::parse("OFF"), None);
        let levels = |w: Writes| w.levels().map(Scope::as_str).collect::<Vec<_>>();
        assert_eq!(levels(Writes::On), ["read", "draft", "write"]);
        assert_eq!(levels(Writes::Drafts), ["read", "draft"]);
        assert_eq!(levels(Writes::Off), ["read"]);
        assert_eq!(Writes::On.cap(Scopes::READ_WRITE), Scopes::READ_WRITE);
        assert_eq!(Writes::Drafts.cap(Scopes::READ_WRITE), Scopes::READ_DRAFT);
        assert_eq!(Writes::Drafts.cap(Scopes::READ_ONLY), Scopes::READ_ONLY);
        assert_eq!(Writes::Off.cap(Scopes::READ_DRAFT), Scopes::READ_ONLY);
    }
}
