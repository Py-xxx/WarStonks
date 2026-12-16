//! Versions of the maths. Bump with a reason; the app keys its caches and track record on them.
#![allow(unused_imports)]

use crate::*;
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use time::format_description::well_known::Rfc3339;
use time::{Duration as TimeDuration, OffsetDateTime};

// Bump whenever the entry/exit zone or pricing math changes so cached analytics
// recompute instead of serving values from the old formula. v6: recency/volume-weighted
// zone anchors + regime guard. v9: `warmup_points` for Market › Charts' indicators.
// v10 (3.1.1): chart series read `stats_history` (hourly beyond 48 h); zones unchanged.
pub const ANALYTICS_CACHE_VERSION: i64 = 10;

/// Version of the rules in `build_action_card`, stored on every `recommendation_outcomes` row so
/// the track record only grades suggestions the current rules made. 1 = zone, book and confidence
/// only. 2 = plus the risk, edge and liquidity vetoes (layout pass 2026-12, which folded the
/// frontend's trade posture into this one verdict).
pub const ACTION_RULE_VERSION: i64 = 2;
