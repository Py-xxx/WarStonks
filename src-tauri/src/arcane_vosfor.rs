//! How much Vosfor Loid gives for dissolving an arcane.
//!
//! Neither Warframe.Market nor the catalog has this, so it ships with the app and needs a line for
//! each new arcane; one that is missing reads as unknown, never 0. Taken 2026-12-28 from the
//! Warframe wiki's `Module:Arcane/data` and checked against the game's own `distillPointValue`
//! (warframe-public-export-plus). They differ only on Secondary Cryogenic (wiki 20, game 24), where
//! the game's figure is used.

use serde::Serialize;
use Rarity::{Common, Legendary, Rare, Uncommon};

/// Decides the credits a trade costs, so it travels with the Vosfor.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Rarity {
    Common,
    Uncommon,
    Rare,
    Legendary,
}

/// Vosfor for one unranked copy and the rarity, then the arcanes (Warframe.Market slugs).
#[rustfmt::skip]
const ARCANES: &[(i64, Rarity, &[&str])] = &[
    (12, Common, &[
        "magus_accelerant", "magus_anomaly", "magus_drive", "magus_firewall", "magus_husk",
        "magus_overload", "magus_vigor", "virtuos_null", "virtuos_spike", "virtuos_surge",
        "virtuos_tempo",
    ]),
    (12, Rare, &[
        "shotgun_chipflip",
    ]),
    (14, Common, &[
        "arcane_consequence", "arcane_ice", "arcane_momentum", "arcane_nullifier",
        "arcane_tempo", "arcane_warmth",
    ]),
    (18, Uncommon, &[
        "arcane_intention", "exodia_triumph", "exodia_valor", "magus_aggress", "magus_cadence",
        "magus_cloud", "magus_glitch", "magus_repair", "magus_replenish", "melee_fortification",
        "melee_retaliation", "virtuos_forge", "virtuos_fury", "virtuos_strike", "virtuos_trojan",
    ]),
    (20, Rare, &[
        "arcane_blade_charger", "arcane_bodyguard", "arcane_pistoleer", "arcane_primary_charger",
        "arcane_tanker", "primary_deadhead", "primary_dexterity", "primary_merciless",
        "secondary_deadhead", "secondary_dexterity", "secondary_merciless",
    ]),
    (21, Uncommon, &[
        "arcane_acceleration", "arcane_agility", "arcane_awakening", "arcane_deflection",
        "arcane_eruption", "arcane_guardian", "arcane_healing", "arcane_phantasm",
        "arcane_resistance", "arcane_strike", "arcane_trickery", "arcane_velocity",
        "arcane_victory",
    ]),
    (22, Rare, &[
        "arcane_blessing", "arcane_rise", "cascadia_accuracy", "cascadia_empowered",
        "cascadia_flare", "cascadia_overcharge", "conjunction_voltage", "emergence_dissipate",
        "emergence_renewed", "emergence_savior", "eternal_eradicate", "eternal_logistics",
        "eternal_onslaught", "fractalized_reset", "molt_augmented", "molt_efficiency",
        "molt_reconstruct", "molt_vigor", "primary_frostbite",
    ]),
    (24, Rare, &[
        "akimbo_slip_shot", "arcane_barricade", "arcane_battery", "arcane_bellicose",
        "arcane_camisado", "arcane_circumvent", "arcane_concentration", "arcane_crepuscular",
        "arcane_double_back", "arcane_excision", "arcane_expertise", "arcane_glacier",
        "arcane_ice_storm", "arcane_impetus", "arcane_investment", "arcane_persistence",
        "arcane_power_ramp", "arcane_rapport", "arcane_sculptor", "arcane_steadfast",
        "arcane_thermodynamic", "arcane_transposition", "arcane_truculence", "exodia_brave",
        "exodia_force", "exodia_hunt", "exodia_might", "magus_destruct", "magus_elevate",
        "magus_lockdown", "magus_melt", "magus_nourish", "magus_phase", "magus_revert",
        "melee_afflictions", "melee_animosity", "melee_assimilation", "melee_careen",
        "melee_doughty", "melee_exposure", "melee_influence", "melee_scourge", "melee_vortex",
        "primary_blight", "primary_bulwark", "primary_compression", "primary_crux",
        "primary_darkshot", "primary_debilitate", "primary_exhilarate", "primary_obstruct",
        "primary_overcharge", "primary_plated_round", "residual_boils", "residual_malodor",
        "residual_shock", "residual_viremia", "secondary_cryogenic", "secondary_dauntless",
        "secondary_encumber", "secondary_enervate", "secondary_fortifier", "secondary_irradiate",
        "secondary_kinship", "secondary_outburst", "secondary_surge", "secondary_targe",
        "shotgun_vendetta", "theorem_contagion", "theorem_demulcent", "theorem_infection",
        "virtuos_ghost", "virtuos_shadow", "zid_an_asheir", "zid_an_haras", "zid_an_osbok",
        "zid_an_sek_eel", "zid_an_uskos",
    ]),
    (28, Rare, &[
        "arcane_aegis", "arcane_arachne", "arcane_avenger", "arcane_fury", "arcane_precision",
        "arcane_pulse", "arcane_rage", "arcane_ultimatum",
    ]),
    (36, Rare, &[
        "pax_bolt", "pax_charge", "pax_seeker", "pax_soar",
    ]),
    (84, Legendary, &[
        "arcane_escapist", "arcane_hot_shot", "arcane_reaper", "arcane_universal_fallout",
        "longbow_sharpshot", "melee_crescendo", "melee_duplicate", "secondary_shiver",
    ]),
    (98, Legendary, &[
        "arcane_barrier", "arcane_energize", "arcane_grace",
    ]),
];

/// Vosfor for one unranked copy, and the rarity. `None` for an arcane newer than the table.
pub fn arcane_facts(slug: &str) -> Option<(i64, Rarity)> {
    ARCANES
        .iter()
        .find(|(_, _, slugs)| slugs.contains(&slug))
        .map(|(vosfor, rarity, _)| (*vosfor, *rarity))
}

/// Unranked copies inside one arcane at this rank: 21 at rank 5, 10 at rank 3.
pub fn copies_at_rank(rank: i64) -> i64 {
    (rank + 1) * (rank + 2) / 2
}

/// Vosfor for dissolving this arcane at rank 5: the same as its copies would give one by one.
pub fn rank_five_vosfor(slug: &str) -> Option<i64> {
    arcane_facts(slug).map(|(vosfor, _)| vosfor * copies_at_rank(5))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rank_five_arcane_gives_what_its_copies_would() {
        assert_eq!(rank_five_vosfor("arcane_energize"), Some(2058));
        assert_eq!(rank_five_vosfor("primary_dexterity"), Some(420));
        assert_eq!(rank_five_vosfor("arcane_nobody_added_yet"), None);
    }

    #[test]
    fn copies_follow_the_games_ranks() {
        assert_eq!([0, 1, 3, 5].map(copies_at_rank), [1, 3, 10, 21]);
        assert_eq!(arcane_facts("arcane_barrier"), Some((98, Legendary)));
    }

    #[test]
    fn no_arcane_is_listed_twice() {
        let mut slugs: Vec<_> = ARCANES.iter().flat_map(|(_, _, slugs)| *slugs).collect();
        let listed = slugs.len();
        slugs.sort();
        slugs.dedup();
        assert_eq!(slugs.len(), listed);
    }
}
