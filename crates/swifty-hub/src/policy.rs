//! The risk-tier policy: which route each tier may take, on each channel.
//!
//! These rules live on the server. A hold-to-confirm or a covered switch in the
//! console is a client gesture and proves nothing here.

use serde::Serialize;
use swifty_plugin_api::Tier;

use crate::catalog::{self, ActionDef, Step};
use crate::runtime::index::DeviceIndex;
use crate::sharing::Sharing;

/// A single-use confirmation for a tier 2 action lasts this long.
pub const CONFIRMATION_TTL_MS: i64 = 30_000;
/// A step-up challenge lasts this long once issued.
pub const STEP_UP_TTL_MS: i64 = 60_000;
/// A tier 3 action must have its step-up started within this long.
pub const CRITICAL_PREPARE_TTL_MS: i64 = 120_000;

/// Who someone is in this house. There is one owner, made by first enrollment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Family,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Family => "family",
        }
    }

    /// Anything unrecognised is the lesser role.
    pub fn from_stored(text: &str) -> Self {
        if text == "owner" {
            Role::Owner
        } else {
            Role::Family
        }
    }
}

/// Who is asking, as far as the policy cares: the role, and which person. Each
/// family member and each wall display is a person of its own, and the owner may
/// give one of them a level of their own for a device, wider or narrower than
/// everyone's. Every check below reads that person's level, so there is no way to
/// ask the policy about a role alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Who<'a> {
    pub role: Role,
    /// The person id: a family member's, a display's own, or the owner's.
    pub person: &'a str,
}

impl<'a> Who<'a> {
    pub fn new(role: Role, person: &'a str) -> Self {
        Self { role, person }
    }

    pub fn is_owner(self) -> bool {
        self.role == Role::Owner
    }

    /// How far this device is shared with this person. The owner has everything.
    fn level(self, index: &DeviceIndex, target: &str) -> Sharing {
        if self.is_owner() {
            Sharing::Full
        } else {
            index.sharing_for(target, self.person)
        }
    }
}

impl<'a> From<&'a crate::sessions::Person> for Who<'a> {
    fn from(person: &'a crate::sessions::Person) -> Self {
        Who::new(person.role, &person.user_id)
    }
}

/// Everything a family member may run that does not name one device: the whole
/// house's lights, scenes and rooms. On a device, what a family member may run
/// follows how far the owner shares it (see [`may_run`]); with nothing chosen, that
/// is exactly these actions on the family's classes. Anything not covered either
/// way is owner-only, so a new catalog entry starts out closed.
const FAMILY_ACTIONS: &[&str] = &[
    "state.read",
    "light.power",
    "light.brightness",
    "light.hue",
    "light.white",
    "lights.power",
    "lights.brightness",
    "scene.apply",
    "scene.movie",
    "room.power",
    "room.brightness",
    "room.scene",
    "speaker.volume",
    "speaker.mute",
    "speaker.night",
    "speaker.play",
    "speaker.pause",
    "tv.power",
    "tv.input",
    "tv.key",
    "pets.feed",
    "pets.clean",
];

/// The scenes a person may keep as a favourite.
pub const SCENE_FAVOURITES: &[&str] = &["evening", "focus", "all_off", "movie"];

/// The group of every light, which a family member may read.
const FAMILY_GROUP: &str = "all_bulbs";

/// Whether this person may read this device or see it listed. A family member (and
/// a wall display, which acts as one) sees every device the owner shares with them,
/// seen or controlled: by a level of their own, else the device's. Without a choice
/// of the owner's that goes by each device's class: lights, music, TV, pets and the
/// camera. Anything the index does not know is not seen.
pub fn may_see(index: &DeviceIndex, who: Who<'_>, target: &str) -> bool {
    who.is_owner() || who.level(index, target) >= Sharing::See || target == FAMILY_GROUP
}

/// Whether this person may run this action on this target at all. Checked on the
/// server, for every channel, before anything else about the request, and by the
/// catalog for what it lists.
///
/// A family member runs an action aimed at a device of the kind it is for only when
/// the device is shared with them with [`Sharing::Control`] and the action does not
/// need a passkey step-up there, and an action its plugin added only with
/// [`Sharing::Full`]. Anything else is owner-only unless it is one of the house-wide
/// [`FAMILY_ACTIONS`]. The tier is the one the action has on that device: a plugin's
/// own action needs the passkey unless the owner chose a tap for it there
/// ([`catalog::find_on`]).
pub fn may_run(index: &DeviceIndex, who: Who<'_>, action: &str, target: &str) -> bool {
    match who.role {
        Role::Owner => true,
        Role::Family if action == "state.read" => may_see(index, who, target),
        Role::Family => match (catalog::find_on(index, action, target), index.get(target)) {
            (Some(def), Some(device)) if def.targets.class() == Some(device.class) => {
                shared_to_run(def, device.sharing_for(who.person))
            }
            _ => FAMILY_ACTIONS.contains(&action),
        },
    }
}

/// Whether this person may run this action on anything now: house-wide, or on a
/// device it is for. What Swifty offers a family member follows this, so a socket
/// the owner shares is one it can switch.
pub fn may_run_somewhere(index: &DeviceIndex, who: Who<'_>, action: &str) -> bool {
    may_run(index, who, action, "-")
        || catalog::find(action).is_some_and(|def| {
            def.targets.class().is_some()
                && def.admitted(index).iter().any(|target| may_run(index, who, action, target))
        })
}

/// Whether someone other than the owner, with a device shared this far, may run this
/// action (as it runs on that device) on it. With nothing chosen, a device of the
/// family's classes is controlled, and the catalog's own actions on those classes
/// that need no step-up are exactly what the family could always run on them.
fn shared_to_run(def: &ActionDef, level: Sharing) -> bool {
    let enough = if def.is_custom() { Sharing::Full } else { Sharing::Control };
    level >= enough && def.tier != Tier::Critical
}

/// Whether this person may have a step of a house-wide action (a room, a scene,
/// every light) reach this device: the owner always, anyone else only when it is
/// shared with them with control. "All lights off" from a family member leaves alone
/// a light the owner hid from them or shares to be seen only.
pub fn may_reach(index: &DeviceIndex, who: Who<'_>, target: &str) -> bool {
    who.level(index, target) >= Sharing::Control
}

/// The steps of a plan this person may have run: for the owner all of them, for
/// anyone else those on devices shared with them with control.
pub fn reachable_steps(index: &DeviceIndex, who: Who<'_>, steps: Vec<Step>) -> Vec<Step> {
    steps.into_iter().filter(|step| may_reach(index, who, &step.target)).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    /// One request, with a session.
    Direct,
    /// Prepare, then confirm with the single-use token.
    Confirm,
    /// Prepare, then confirm with a passkey assertion bound to the action.
    StepUp,
}

impl Flow {
    pub fn name(self) -> &'static str {
        match self {
            Flow::Direct => "direct",
            Flow::Confirm => "prepare_confirm",
            Flow::StepUp => "prepare_step_up",
        }
    }
}

pub fn flow(tier: Tier) -> Flow {
    match tier {
        Tier::Read | Tier::Comfort | Tier::SafeDirection => Flow::Direct,
        Tier::Consequential => Flow::Confirm,
        Tier::Critical => Flow::StepUp,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Panel,
    Palette,
    Voice,
    /// Proposed by the model. It follows every rule voice follows.
    Assistant,
}

impl Channel {
    pub fn name(self) -> &'static str {
        match self {
            Channel::Panel => "panel",
            Channel::Palette => "palette",
            Channel::Voice => "voice",
            Channel::Assistant => "assistant",
        }
    }

    /// Only the two client-selectable channels parse. `voice` can only be set
    /// by the server's own voice route.
    pub fn parse_client(text: Option<&str>) -> Option<Self> {
        match text {
            None | Some("panel") => Some(Channel::Panel),
            Some("palette") => Some(Channel::Palette),
            _ => None,
        }
    }

    pub fn from_stored(text: &str) -> Self {
        match text {
            "palette" => Channel::Palette,
            "voice" => Channel::Voice,
            "assistant" => Channel::Assistant,
            _ => Channel::Panel,
        }
    }
}

/// What the voice route may do with a resolved action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceRoute {
    Execute,
    /// Prepared, and it still needs a tap to confirm.
    PrepareForTap,
    /// Prepared only. Voice can never supply the step-up.
    PrepareForStepUp,
}

pub fn voice_route(tier: Tier) -> VoiceRoute {
    match tier {
        // The emergency stop only takes risk away, and it is said by its own name.
        Tier::Read | Tier::Comfort | Tier::SafeDirection => VoiceRoute::Execute,
        Tier::Consequential => VoiceRoute::PrepareForTap,
        Tier::Critical => VoiceRoute::PrepareForStepUp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::index::{self, fixture::DEVICES, DeviceEntry};

    /// A family member with no level of their own anywhere, and the owner.
    const FAMILY: Who<'static> = Who { role: Role::Family, person: "family-member" };
    const OWNER: Who<'static> = Who { role: Role::Owner, person: "owner" };

    #[test]
    fn tiers_map_to_flows() {
        assert_eq!(flow(Tier::Read), Flow::Direct);
        assert_eq!(flow(Tier::Comfort), Flow::Direct);
        assert_eq!(flow(Tier::SafeDirection), Flow::Direct);
        assert_eq!(flow(Tier::Consequential), Flow::Confirm);
        assert_eq!(flow(Tier::Critical), Flow::StepUp);
    }

    #[test]
    fn voice_finishes_tier_one_and_the_emergency_stop_and_prepares_the_rest() {
        assert_eq!(voice_route(Tier::Read), VoiceRoute::Execute);
        assert_eq!(voice_route(Tier::Comfort), VoiceRoute::Execute);
        assert_eq!(voice_route(Tier::Consequential), VoiceRoute::PrepareForTap);
        assert_eq!(voice_route(Tier::Critical), VoiceRoute::PrepareForStepUp);
        assert_eq!(voice_route(Tier::SafeDirection), VoiceRoute::Execute);
    }

    #[test]
    fn clients_cannot_claim_the_voice_channel() {
        assert_eq!(Channel::parse_client(None), Some(Channel::Panel));
        assert_eq!(Channel::parse_client(Some("palette")), Some(Channel::Palette));
        assert_eq!(Channel::parse_client(Some("voice")), None);
    }

    /// The seeded house with a light of each kind added after discovery.
    fn house() -> DeviceIndex {
        let mut entries: Vec<DeviceEntry> = DEVICES
            .iter()
            .map(|d| DeviceEntry { target: d.target.to_string(), name: d.name.to_string(), instance: d.instance })
            .collect();
        for (target, instance) in [("wiz-aabbccddeeff", "wiz"), ("hue-1", "hue")] {
            entries.push(DeviceEntry { target: target.to_string(), name: target.to_string(), instance });
        }
        index::legacy(&entries, &[])
    }

    #[test]
    fn family_is_closed_by_default() {
        let index = house();
        let may_run = |role, action, target| may_run(&index, role, action, target);
        for (action, target) in [
            ("light.power", "bulb1"),
            ("room.power", "abc"),
            ("speaker.volume", "sonos"),
            ("tv.power", "tv"),
            ("pets.feed", "feeder"),
            ("state.read", "camera"),
            ("state.read", "wiz-aabbccddeeff"),
            ("state.read", "hue-1"),
            ("light.power", "hue-1"),
            ("speaker.night", "sonos"),
            ("tv.key", "tv"),
        ] {
            assert!(may_run(FAMILY, action, target), "{action} {target}");
        }
        for (action, target) in [
            ("vm.start", "vm100"),
            ("vm.stop", "vm100"),
            ("host.reboot", "host"),
            ("console.open", "vm102"),
            ("passkey.register", "new"),
            ("passkey.revoke", "x"),
            ("machine.approve", "vm104"),
            ("user.invite", "new"),
            ("print.start", "printer"),
            ("print.estop", "printer"),
            ("router.wireguard_restart", "router"),
            ("state.read", "vm100"),
            ("state.read", "host"),
            ("state.read", "collector"),
            ("state.read", "printer"),
            ("state.read", "all_vms"),
            ("something.new", "x"),
        ] {
            assert!(!may_run(FAMILY, action, target), "{action} {target}");
            assert!(may_run(OWNER, action, target), "{action} {target}");
        }
    }

    #[test]
    fn family_sees_what_the_index_says_is_for_the_family() {
        let index = house();
        for target in ["bulb1", "all_bulbs", "hue", "hue-1", "wiz-aabbccddeeff", "sonos", "sub", "tv", "camera"] {
            assert!(may_see(&index, FAMILY, target), "{target}");
        }
        for target in ["vm100", "all_vms", "host", "printer", "collector", "plex", "router", "wiz-aabbccddeeee", "-"] {
            assert!(!may_see(&index, FAMILY, target), "{target}");
            assert!(may_see(&index, OWNER, target), "{target}");
        }
        assert!(!may_see(&DeviceIndex::default(), FAMILY, "bulb1"), "nothing the index lacks");
    }

    /// The house with two sockets and two air conditioners beside it, nothing shared.
    fn house_with_sockets() -> DeviceIndex {
        let mut entries: Vec<DeviceEntry> = DEVICES
            .iter()
            .map(|d| DeviceEntry { target: d.target.to_string(), name: d.name.to_string(), instance: d.instance })
            .collect();
        for (target, instance) in [("plug-a", "tuya"), ("plug-b", "tuya"), ("ac-a", "toshiba"), ("ac-b", "toshiba")] {
            entries.push(DeviceEntry { target: target.to_string(), name: target.to_string(), instance });
        }
        index::legacy(&entries, &[])
    }

    #[test]
    fn with_nothing_chosen_the_family_sees_and_runs_what_it_always_did() {
        // The rule before per-device sharing, word for word.
        fn before(index: &DeviceIndex, action: &str, target: &str) -> bool {
            let saw =
                index.get(target).is_some_and(|d| d.class.default_audience() == swifty_plugin_api::Audience::Family)
                    || target == FAMILY_GROUP;
            FAMILY_ACTIONS.contains(&action) && (action != "state.read" || saw)
        }
        let index = house_with_sockets();
        let mut targets: Vec<String> = index.all().map(|device| device.target.clone()).collect();
        targets.extend(["all_bulbs", "all_vms", "-", "ghost", "new", "evening", "movie"].map(str::to_string));
        let mut checked = 0;
        for def in catalog::all() {
            for target in &targets {
                assert_eq!(
                    may_run(&index, FAMILY, def.id, target),
                    before(&index, def.id, target),
                    "{} {target}",
                    def.id
                );
                assert!(may_run(&index, OWNER, def.id, target));
                checked += 1;
            }
        }
        for target in &targets {
            let saw = before(&index, "state.read", target);
            assert_eq!(may_see(&index, FAMILY, target), saw, "{target}");
        }
        assert!(checked > 1000, "{checked}");
    }

    #[test]
    fn a_shared_socket_and_air_conditioner_are_seen_and_controlled() {
        let index = index::with_sharing(
            &house_with_sockets(),
            &[("plug-a", Sharing::Control), ("ac-a", Sharing::Control), ("plug-b", Sharing::See)],
        );
        let family = |action, target| may_run(&index, FAMILY, action, target);
        assert!(family("plug.power", "plug-a"));
        for action in ["ac.power", "ac.mode", "ac.temperature", "ac.fan", "state.read"] {
            assert!(family(action, "ac-a"), "{action}");
        }
        assert!(may_see(&index, FAMILY, "plug-b") && family("state.read", "plug-b"), "seen");
        assert!(!family("plug.power", "plug-b"), "seen only: nothing runs");
        assert!(!may_see(&index, FAMILY, "ac-b") && !family("ac.power", "ac-b"), "ac-b is not shared");
        // The action has to be for the kind of device it names.
        assert!(!family("plug.power", "ac-a"));
        assert!(may_run_somewhere(&index, FAMILY, "plug.power"));
        assert!(may_run_somewhere(&index, FAMILY, "ac.temperature"));
        let unshared = house_with_sockets();
        assert!(!may_run_somewhere(&unshared, FAMILY, "plug.power"));
        assert!(!may_run_somewhere(&unshared, FAMILY, "ac.temperature"));
        assert!(may_run_somewhere(&unshared, FAMILY, "light.power"));
        assert!(may_run_somewhere(&unshared, OWNER, "vm.stop"));
    }

    #[test]
    fn control_never_reaches_a_step_up_or_an_action_a_plugin_added() {
        let index = index::with_sharing(
            &house_with_sockets(),
            &[
                ("vm100", Sharing::Control),
                ("host", Sharing::Control),
                ("router", Sharing::Control),
                ("printer", Sharing::Control),
            ],
        );
        let family = |action, target| may_run(&index, FAMILY, action, target);
        // Shared explicitly: the printer's own actions, its emergency stop included,
        // and starting a computer, which is not critical.
        for (action, target) in
            [("print.estop", "printer"), ("print.start", "printer"), ("print.pause", "printer"), ("vm.start", "vm100")]
        {
            assert!(family(action, target), "{action} {target}");
        }
        for (action, target) in [
            ("vm.stop", "vm100"),
            ("vm.restart", "vm100"),
            ("vm.force_stop", "vm100"),
            ("console.open", "vm100"),
            ("machine.remove", "vm100"),
            ("host.reboot", "host"),
            ("host.shutdown", "host"),
            ("router.wireguard_restart", "router"),
        ] {
            assert!(!family(action, target), "{action} {target}");
        }
        // Unshared, the printer stays the owner's, emergency stop and all.
        assert!(!may_run(&house_with_sockets(), FAMILY, "print.estop", "printer"));
    }

    #[test]
    fn hiding_or_showing_only_takes_away_what_the_family_had() {
        let index = index::with_sharing(
            &house_with_sockets(),
            &[("bulb1", Sharing::Hidden), ("tv", Sharing::See), ("camera", Sharing::Hidden)],
        );
        let family = |action, target| may_run(&index, FAMILY, action, target);
        assert!(!may_see(&index, FAMILY, "bulb1") && !family("state.read", "bulb1"));
        assert!(!family("light.power", "bulb1") && !family("light.brightness", "bulb1"));
        assert!(family("light.power", "bulb2"), "the other lights are as they were");
        assert!(may_see(&index, FAMILY, "tv") && !family("tv.power", "tv") && !family("tv.key", "tv"));
        assert!(!may_see(&index, FAMILY, "camera"));
        assert!(family("lights.power", "all_bulbs") && family("room.power", "abc"), "house-wide actions remain");
        assert!(may_run(&index, OWNER, "light.power", "bulb1") && may_see(&index, OWNER, "bulb1"));
    }

    #[test]
    fn a_house_wide_action_skips_what_is_not_controlled() {
        use swifty_plugin_api::Op;
        let index = index::with_sharing(
            &house_with_sockets(),
            &[("bulb2", Sharing::Hidden), ("bulb3", Sharing::See), ("plug-a", Sharing::Control)],
        );
        let steps = || {
            ["bulb1", "bulb2", "bulb3", "bulb4", "plug-a", "plug-b", "ghost"]
                .map(|target| Step { target: target.to_string(), op: Op::LightPower { on: false } })
                .to_vec()
        };
        let targets = |steps: Vec<Step>| steps.into_iter().map(|step| step.target).collect::<Vec<_>>();
        assert_eq!(targets(reachable_steps(&index, FAMILY, steps())), ["bulb1", "bulb4", "plug-a"]);
        assert_eq!(targets(reachable_steps(&index, OWNER, steps())).len(), 7);
    }

    /// Each catalog action on each target, as this person may run, see and reach it.
    fn everything(index: &DeviceIndex, who: Who<'_>) -> Vec<(String, String, bool, bool, bool)> {
        let mut targets: Vec<String> = index.all().map(|device| device.target.clone()).collect();
        targets.extend(["all_bulbs", "all_vms", "-", "ghost", "new", "evening", "movie"].map(str::to_string));
        let mut out = Vec::new();
        for def in catalog::all() {
            for target in &targets {
                out.push((
                    def.id.to_string(),
                    target.clone(),
                    may_run(index, who, def.id, target),
                    may_see(index, who, target),
                    may_reach(index, who, target),
                ));
            }
        }
        out
    }

    #[test]
    fn without_a_level_of_their_own_a_person_has_exactly_the_devices_level() {
        let shared = index::with_sharing(
            &house_with_sockets(),
            &[("plug-a", Sharing::Control), ("bulb2", Sharing::Hidden), ("tv", Sharing::See)],
        );
        // Levels for two other people, wider and narrower, on the same devices.
        let others = index::with_person_sharing(
            &shared,
            &[
                ("plug-b", "partner", Sharing::Control),
                ("bulb1", "guest", Sharing::Hidden),
                ("plug-a", "guest", Sharing::See),
                ("vm100", "partner", Sharing::Control),
            ],
        );
        let before = everything(&shared, FAMILY);
        assert_eq!(everything(&others, FAMILY), before, "a family member with no level of their own");
        let display = Who::new(Role::Family, "hall-display");
        assert_eq!(everything(&others, display), before, "a display with no level of its own");
        assert_eq!(everything(&others, OWNER), everything(&shared, OWNER), "the owner, as ever");
        assert!(before.len() > 1000, "{}", before.len());
        // And with nothing chosen at all, still what the family always had.
        let plain = house_with_sockets();
        assert_eq!(everything(&index::with_person_sharing(&plain, &[]), FAMILY), everything(&plain, FAMILY));
    }

    #[test]
    fn a_persons_own_level_widens_or_narrows_for_them_only() {
        use swifty_plugin_api::Op;
        let index = index::with_person_sharing(
            &house_with_sockets(),
            &[
                ("plug-a", "partner", Sharing::Control),
                ("ac-a", "partner", Sharing::See),
                ("bulb1", "guest", Sharing::Hidden),
                ("tv", "guest", Sharing::See),
                ("vm100", "partner", Sharing::Control),
                ("host", "partner", Sharing::Control),
            ],
        );
        let partner = Who::new(Role::Family, "partner");
        let guest = Who::new(Role::Family, "guest");

        // Wider: a socket nobody else has, and an air conditioner to look at.
        assert!(may_see(&index, partner, "plug-a") && may_run(&index, partner, "plug.power", "plug-a"));
        assert!(!may_see(&index, guest, "plug-a") && !may_run(&index, guest, "plug.power", "plug-a"));
        assert!(!may_see(&index, FAMILY, "plug-a"));
        assert!(may_see(&index, partner, "ac-a") && !may_run(&index, partner, "ac.power", "ac-a"), "seen only");
        assert!(may_run_somewhere(&index, partner, "plug.power"));
        assert!(!may_run_somewhere(&index, guest, "plug.power") && !may_run_somewhere(&index, FAMILY, "plug.power"));

        // Narrower: a light and the TV the guest's display does not get.
        assert!(!may_see(&index, guest, "bulb1") && !may_run(&index, guest, "light.power", "bulb1"));
        assert!(!may_run(&index, guest, "state.read", "bulb1"));
        assert!(may_run(&index, guest, "light.power", "bulb2"), "the other lights are as they were");
        assert!(may_see(&index, guest, "tv") && !may_run(&index, guest, "tv.power", "tv"));
        assert!(may_run(&index, partner, "light.power", "bulb1") && may_run(&index, partner, "tv.power", "tv"));

        // Control for one person still never reaches a step-up or a plugin's own action.
        assert!(may_run(&index, partner, "vm.start", "vm100"));
        for (action, target) in [("vm.stop", "vm100"), ("console.open", "vm100"), ("host.reboot", "host")] {
            assert!(!may_run(&index, partner, action, target), "{action} {target}");
        }

        // A house-wide action from each reaches only what each controls.
        let steps = || {
            ["bulb1", "bulb2", "plug-a", "tv"]
                .map(|target| Step { target: target.to_string(), op: Op::LightPower { on: false } })
                .to_vec()
        };
        let targets = |steps: Vec<Step>| steps.into_iter().map(|step| step.target).collect::<Vec<_>>();
        assert_eq!(targets(reachable_steps(&index, guest, steps())), ["bulb2"]);
        assert_eq!(targets(reachable_steps(&index, partner, steps())), ["bulb1", "bulb2", "plug-a", "tv"]);
        assert_eq!(targets(reachable_steps(&index, FAMILY, steps())), ["bulb1", "bulb2", "tv"]);
    }

    #[test]
    fn an_unknown_stored_role_is_the_lesser_one() {
        assert_eq!(Role::from_stored("owner"), Role::Owner);
        assert_eq!(Role::from_stored("family"), Role::Family);
        assert_eq!(Role::from_stored("admin"), Role::Family);
        assert_eq!(Role::from_stored(""), Role::Family);
    }

    #[test]
    fn the_windows_in_the_spec() {
        assert_eq!(CONFIRMATION_TTL_MS, 30_000);
        assert_eq!(STEP_UP_TTL_MS, 60_000);
    }
}
