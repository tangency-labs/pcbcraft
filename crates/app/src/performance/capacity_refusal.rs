//! Capacity diagnostics used by replay, with matcher coverage in the default test build.

use pcbcraft_engine::board::track::{MAX_TRACKS, MAX_VIAS};

/// Whether an engine message reports exceeding the inclusive board track/via limit.
pub(super) fn is_capacity_refusal(message: &str) -> bool {
    let Some((resource, detail)) = message.strip_prefix("limit ").and_then(|rest| rest.split_once(" (")) else {
        return false;
    };
    let maximum = match resource {
        "tracks" => MAX_TRACKS,
        "vias" => MAX_VIAS,
        _ => return false,
    };
    detail.split_once(") exceeded: count ").is_some_and(|(reported_maximum, count)| {
        reported_maximum.parse::<usize>() == Ok(maximum) && count.parse::<usize>().is_ok_and(|count| count > maximum)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_refusal_requires_an_exceeded_board_track_or_via_limit() {
        assert!(is_capacity_refusal(&format!("limit tracks ({MAX_TRACKS}) exceeded: count {}", MAX_TRACKS + 1)));
        assert!(is_capacity_refusal(&format!("limit vias ({MAX_VIAS}) exceeded: count {}", MAX_VIAS + 1)));
        assert!(!is_capacity_refusal(&format!("must select at most {MAX_VIAS} vias")));
        assert!(!is_capacity_refusal(&format!("limit path_points ({MAX_TRACKS}) exceeded: count {}", MAX_TRACKS + 1)));
        assert!(!is_capacity_refusal(&format!("limit vias ({MAX_VIAS}) exceeded: count {MAX_VIAS}")));
        assert!(!is_capacity_refusal(&format!("limit vias ({MAX_VIAS}) exceeded: count unknown")));
        assert!(!is_capacity_refusal(&format!("limit vias (1) exceeded: count {}", MAX_VIAS + 1)));
    }
}
