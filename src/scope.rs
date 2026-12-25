//! Scopes: the kinds of access a Grant has (ADR-0012, which supersedes
//! ADR-0011's nested Scopes). Shared by the OAuth layer (requested at
//! `/authorize`, chosen on Consent, returned by `/token`), the vault (stored
//! with the Grant) and the MCP layer (which tools a caller sees and may call).

use std::fmt;

/// One kind of access. Scopes are flags (ADR-0012): `read` is always granted,
/// `draft` and `bots` are independent of each other, and `write` implies
/// both. The user picks them on the Consent screen; changing them means a new
/// Grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// Every tool that only fetches data.
    Read,
    /// Writing Drafts: nothing that others can see happens in the user's name.
    Draft,
    /// Deploying and running the bots the user connects (#213), on a separate
    /// page with each bot's token: nothing in the user's Chats.
    Bots,
    /// Every tool that changes anything in Telegram, in any Chat a tool can
    /// name, Drafts and bots included.
    Write,
}

/// Scope names of before ADR-0010 that are no Scope now. Asked for at
/// `/authorize` they mean `write`; stored with a Grant that has no other
/// Scope than `read` they make it read-only and [`Scopes::predates_write`].
const LEGACY_WRITE: [&str; 2] = ["send", "organize"];

impl Scope {
    /// Every Scope, in canonical order: the order of `scopes_supported`.
    pub const ALL: [Scope; 4] = [Scope::Read, Scope::Draft, Scope::Bots, Scope::Write];

    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Read => "read",
            Scope::Draft => "draft",
            Scope::Bots => "bots",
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

    /// This Scope's bit and the bits of every Scope it implies: `write`
    /// implies `draft` and `bots`; every Scope implies `read`.
    fn bits_implied(self) -> u8 {
        match self {
            Scope::Write => SCOPE_BITS,
            scope => scope.bit() | Scope::Read.bit(),
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `TG_MCP_WRITES` (#152, ADR-0011, ADR-0012): which Scopes the operator lets
/// Grants use. Below `on` the stored Grants keep their Scopes; they work
/// without the others only while the switch stays there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Writes {
    /// Every Scope.
    #[default]
    On,
    /// `read` and `draft`: nothing is ever sent, and no bot is reached.
    Drafts,
    /// `read` only: nothing is written to Telegram, Drafts and bots included.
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

    /// The bits of the Scopes a Grant may use here.
    fn allowed(self) -> u8 {
        match self {
            Writes::On => SCOPE_BITS,
            Writes::Drafts => Scope::Read.bit() | Scope::Draft.bit(),
            Writes::Off => Scope::Read.bit(),
        }
    }

    /// Whether a Grant may use `scope` here.
    pub fn allows(self, scope: Scope) -> bool {
        self.allowed() & scope.bit() != 0
    }

    /// The Scopes this server has, in canonical order: `scopes_supported`,
    /// and the boxes Consent offers.
    pub fn offered(self) -> impl Iterator<Item = Scope> {
        Scope::ALL.into_iter().filter(move |s| self.allows(*s))
    }

    /// `scopes` as a new Grant may get them here: what the switch doesn't
    /// allow is dropped (`write` asked for under `drafts` gets `draft`, `bots`
    /// gets nothing).
    pub fn cap(self, scopes: Scopes) -> Scopes {
        Scopes((scopes.0 & !SCOPE_BITS) | (scopes.0 & self.allowed()))
    }
}

impl fmt::Display for Writes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A set of Scopes that always contains [`Scope::Read`], and with `write`
/// also `draft` and `bots`. Displays as an OAuth `scope` value,
/// space-separated in canonical order: `read`, then `write` alone if it is
/// there (it implies the others), otherwise `draft` and/or `bots`: `read`,
/// `read draft`, `read bots`, `read draft bots` or `read write`.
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
const _: () = assert!(
    Scope::Read as u8 == 0
        && Scope::Draft as u8 == 1
        && Scope::Bots as u8 == 2
        && Scope::Write as u8 == 3
);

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

    /// `read bots`.
    pub const READ_BOTS: Scopes = Scopes(1 | 4);

    /// `read draft bots`.
    pub const READ_DRAFT_BOTS: Scopes = Scopes(1 | 2 | 4);

    /// `read write` (and `draft` and `bots`, which `write` implies).
    pub const READ_WRITE: Scopes = Scopes(SCOPE_BITS);

    /// These Scopes plus `scope` (and what it implies). Adding any Scope but
    /// `read` drops the predating mark.
    pub fn with(self, scope: Scope) -> Scopes {
        let scopes = Scopes(self.0 | scope.bits_implied());
        if scope > Scope::Read {
            Scopes(scopes.0 & !PREDATES_WRITE)
        } else {
            scopes
        }
    }

    /// Whether `scope` is in the set: `write` brings `draft` and `bots` with it.
    pub fn contains(self, scope: Scope) -> bool {
        self.0 & scope.bit() != 0
    }

    /// As granted: `read`, then `write` alone if it is there, otherwise
    /// `draft` and/or `bots`.
    pub fn iter(self) -> impl Iterator<Item = Scope> {
        let shown = move |scope: Scope| match scope {
            Scope::Read => true,
            Scope::Write => self.writes(),
            _ => !self.writes() && self.contains(scope),
        };
        Scope::ALL.into_iter().filter(move |s| shown(*s))
    }

    /// Whether `write` is in the set.
    pub fn writes(self) -> bool {
        self.contains(Scope::Write)
    }

    /// Read-only because the Grant was stored with `send` or `organize` (and
    /// no other Scope) before `write` existed: connecting again gets writes back.
    pub fn predates_write(self) -> bool {
        self.0 & PREDATES_WRITE != 0
    }

    /// These Scopes while the operator's switch is at `writes`: none it
    /// doesn't allow, marked so a refused tool and the `instructions` say why.
    /// The stored Grant keeps its Scopes: with the switch back on, it has them again.
    pub fn under(self, writes: Writes) -> Scopes {
        let kept = self.0 & !SCOPE_BITS & !(WRITES_OFF | DRAFTS_ONLY);
        let mark = match writes {
            Writes::On => 0,
            Writes::Drafts => DRAFTS_ONLY,
            Writes::Off => WRITES_OFF,
        };
        Scopes(kept | (self.0 & writes.allowed()) | mark)
    }

    /// Read-only because the server's operator turned writing off.
    pub fn writes_off(self) -> bool {
        self.0 & WRITES_OFF != 0
    }

    /// At most `draft` because the server's operator allows Drafts only:
    /// nothing is sent and no bot is reached.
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
    /// with no Scope but `read` they mark the set as predating `write`.
    pub fn from_stored(value: &str) -> Scopes {
        let names = || value.split(' ');
        let scopes: Scopes = names().filter_map(Scope::parse).collect();
        if scopes.0 & SCOPE_BITS == Scope::Read.bit()
            && names().any(|name| LEGACY_WRITE.contains(&name))
        {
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

    /// Every set a Grant can have, as granted.
    const EVERY: [(Scopes, &str); 5] = [
        (Scopes::READ_ONLY, "read"),
        (Scopes::READ_DRAFT, "read draft"),
        (Scopes::READ_BOTS, "read bots"),
        (Scopes::READ_DRAFT_BOTS, "read draft bots"),
        (Scopes::READ_WRITE, "read write"),
    ];

    #[test]
    fn read_is_always_there_and_first_and_write_implies_draft_and_bots() {
        assert_eq!(Scopes::default(), Scopes::READ_ONLY);
        for (scopes, shown) in EVERY {
            assert_eq!(scopes.to_string(), shown);
            assert!(scopes.contains(Scope::Read), "{shown}");
            assert!(!scopes.predates_write(), "{shown}");
        }
        let write = Scopes::READ_ONLY.with(Scope::Write);
        assert_eq!(write, Scopes::READ_WRITE);
        assert!(write.contains(Scope::Draft) && write.contains(Scope::Bots));
        assert!(write.writes());
        // `draft` and `bots` are independent: neither brings the other.
        let draft = Scopes::READ_ONLY.with(Scope::Draft);
        let bots = Scopes::READ_ONLY.with(Scope::Bots);
        assert_eq!(draft, Scopes::READ_DRAFT);
        assert_eq!(bots, Scopes::READ_BOTS);
        assert!(!draft.contains(Scope::Bots) && !draft.writes());
        assert!(!bots.contains(Scope::Draft) && !bots.writes());
        assert_eq!(draft.with(Scope::Bots), Scopes::READ_DRAFT_BOTS);
        assert!(!Scopes::READ_DRAFT_BOTS.writes());
        for (scopes, _) in EVERY {
            assert_eq!(scopes.with(Scope::Write), Scopes::READ_WRITE);
        }
        assert!(!Scopes::READ_ONLY.contains(Scope::Draft));
    }

    #[test]
    fn requests_parse_into_canonical_sets() {
        for (value, expected) in [
            (None, "read"),
            (Some(""), "read"),
            (Some("read"), "read"),
            (Some("draft"), "read draft"),
            (Some("read draft"), "read draft"),
            (Some("bots"), "read bots"),
            (Some("bots draft"), "read draft bots"),
            (Some("read draft bots write"), "read write"),
            (Some("write"), "read write"),
            (Some("draft write"), "read write"),
            (Some("bots write"), "read write"),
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
            "Bots",
            "bot",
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
        for (scopes, shown) in EVERY {
            assert_eq!(Scopes::from_stored(shown), scopes, "{shown}");
        }
        assert_eq!(Scopes::from_stored("read teleport"), Scopes::READ_ONLY);
        assert_eq!(
            Scopes::from_stored("read write teleport"),
            Scopes::READ_WRITE
        );
        assert_eq!(Scopes::from_stored(""), Scopes::READ_ONLY);
        // Grants stored with `write` (0.5.0 to 0.7.0) reach bots now.
        assert!(Scopes::from_stored("read write").contains(Scope::Bots));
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
        // Nor this: a legacy name next to `bots` makes it no Grant of before 0.5.0.
        assert_eq!(Scopes::from_stored("read bots send"), Scopes::READ_BOTS);
    }

    #[test]
    fn a_grant_stored_with_send_or_organize_but_no_draft_is_read_only_and_predates_write() {
        for stored in ["read send", "read organize", "read send organize"] {
            let scopes = Scopes::from_stored(stored);
            assert!(!scopes.contains(Scope::Draft), "{stored}");
            assert!(!scopes.contains(Scope::Bots), "{stored}");
            assert!(scopes.predates_write(), "{stored}");
            assert_eq!(scopes.to_string(), "read", "{stored}");
        }
        assert!(!Scopes::from_stored("read").predates_write());
    }

    #[test]
    fn writes_off_leaves_read_and_says_why() {
        for scopes in EVERY
            .map(|(s, _)| s)
            .into_iter()
            .chain([Scopes::from_stored("read send")])
        {
            let off = scopes.under(Writes::Off);
            assert_eq!(off.to_string(), "read", "{scopes:?}");
            assert!(!off.contains(Scope::Draft) && !off.contains(Scope::Bots));
            assert!(off.writes_off(), "{scopes:?}");
            assert!(!off.drafts_only_by_operator(), "{scopes:?}");
        }
        assert!(!Scopes::READ_WRITE.writes_off());
    }

    #[test]
    fn drafts_only_keeps_draft_drops_bots_and_write_and_says_why() {
        for (scopes, kept) in [
            (Scopes::READ_WRITE, Scopes::READ_DRAFT),
            (Scopes::READ_DRAFT_BOTS, Scopes::READ_DRAFT),
            (Scopes::READ_DRAFT, Scopes::READ_DRAFT),
            (Scopes::READ_BOTS, Scopes::READ_ONLY),
            (Scopes::READ_ONLY, Scopes::READ_ONLY),
        ] {
            let drafts = scopes.under(Writes::Drafts);
            assert_eq!(drafts.to_string(), kept.to_string(), "{scopes:?}");
            assert!(!drafts.contains(Scope::Bots), "{scopes:?}");
            assert!(drafts.drafts_only_by_operator(), "{scopes:?}");
            assert!(!drafts.writes_off(), "{scopes:?}");
        }
        assert_eq!(Scopes::READ_WRITE.under(Writes::On), Scopes::READ_WRITE);
        assert!(
            Scopes::from_stored("read send")
                .under(Writes::Drafts)
                .predates_write()
        );
        // Back on, the stored Scopes come back whole.
        assert_eq!(
            Scopes::READ_WRITE
                .under(Writes::Drafts)
                .under(Writes::On)
                .to_string(),
            "read draft"
        );
    }

    #[test]
    fn the_switch_reads_on_drafts_or_off_and_caps_what_a_grant_gets() {
        assert_eq!(Writes::default(), Writes::On);
        for writes in [Writes::On, Writes::Drafts, Writes::Off] {
            assert_eq!(Writes::parse(writes.as_str()), Some(writes));
        }
        assert_eq!(Writes::parse("OFF"), None);
        let offered = |w: Writes| w.offered().map(Scope::as_str).collect::<Vec<_>>();
        assert_eq!(offered(Writes::On), ["read", "draft", "bots", "write"]);
        assert_eq!(offered(Writes::Drafts), ["read", "draft"]);
        assert_eq!(offered(Writes::Off), ["read"]);
        for (scopes, _) in EVERY {
            assert_eq!(Writes::On.cap(scopes), scopes);
            assert_eq!(Writes::Off.cap(scopes), Scopes::READ_ONLY);
        }
        assert_eq!(Writes::Drafts.cap(Scopes::READ_WRITE), Scopes::READ_DRAFT);
        assert_eq!(
            Writes::Drafts.cap(Scopes::READ_DRAFT_BOTS),
            Scopes::READ_DRAFT
        );
        assert_eq!(Writes::Drafts.cap(Scopes::READ_BOTS), Scopes::READ_ONLY);
        assert_eq!(Writes::Drafts.cap(Scopes::READ_ONLY), Scopes::READ_ONLY);
    }
}
