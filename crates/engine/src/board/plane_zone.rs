//! Reviewed creation of an ordinary editable zone from a board's explicit plane default.
//! Neither preview nor apply calculates fill or adds another geometry or ownership record.
use super::{
    fill::FillObservation,
    reference_intent::{ReferenceBinding, ReferenceBindingState},
    view::{BoardTarget, BoardView},
    zones::{self, Options, Zone, ZoneDraft},
};
use crate::{CommandError, Session, schematic::Point};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Review a whole-board zone from an active plane default on a zone-free layer, or an exact match.
pub const PREVIEW_PLANE_ZONE: &str = "pcb.preview_plane_zone";
/// Create the exact reviewed zone on a zone-free layer, or return an exact match without editing it.
pub const APPLY_PLANE_ZONE: &str = "pcb.apply_plane_zone";

/// The proposed authored outline, not a prediction of the eventual filled copper.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PlaneZonePlan {
    pub layer: Uuid,
    pub net: Uuid,
    /// Fixed integer-nanometre envelope of the resolved stock. Fill clips it to the actual board.
    pub points: [Point; 4],
    pub options: Options,
    /// The existing UUID when these exact authored settings and rectangle already exist.
    pub existing_zone: Option<Uuid>,
}

/// Complete review and deterministic digest bound to the addressed opening and revision.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PlaneZoneReview {
    pub project: Uuid,
    pub opening: u64,
    pub board: Uuid,
    pub expected_revision: u64,
    pub plan: PlaneZonePlan,
    /// Use with the same arguments in Apply. A review digest is not an authorization token.
    pub acceptance: String,
}

/// The generated or matched zone's current fill state, independent of authored creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaneZoneFillState {
    /// No fill for the current board is completed; this command does not schedule a pour.
    Pending,
    /// Existing explicit Remove pours suppression is still in effect.
    Unfilled,
    /// A calculation for this zone is current; it may have retained no islands.
    Ready,
    /// The current fill failed or contains no calculation for this zone.
    Unavailable,
}

/// Apply returns the native zone UUID and whether it was newly authored.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PlaneZoneChange {
    pub revision: u64,
    pub zone: Uuid,
    pub created: bool,
    pub fill_state: PlaneZoneFillState,
}

impl PlaneZonePlan {
    /// Resolve one layer's explicit active default and valid stock. A new whole-board zone needs
    /// an empty layer and the ordinary zone edit's geometry support. An exact existing match
    /// changes nothing and also works beside teardrops, but unresolved same-layer nets
    /// must be reviewed before that match can be confirmed.
    fn on_board(view: BoardView<'_>, layer: Uuid, net: Option<Uuid>, options: Options) -> Result<Self, CommandError> {
        if !view.setup().is_some_and(|setup| setup.copper_stack().any(|copper| copper.layer == layer)) {
            return Err(CommandError::InvalidParams("Choose a copper layer on this board.".into()));
        }
        let net = match net {
            // An explicit net is a fresh selection: it must be an active registered net, and a
            // split or retired record can never be chosen.
            Some(net) => match view.zone_net_state(net) {
                "active" => net,
                state => return Err(CommandError::InvalidParams(format!("Net {net} is {state}. Choose an active net."))),
            },
            // The saved default is a prefill; it must already be reviewed and ready.
            None => {
                let net = view.reference_intent().plane_default(layer).ok_or_else(|| {
                    CommandError::InvalidParams("Name a plane net for this layer, or assign a plane default in Board Setup.".into())
                })?;
                match view.reference_binding_state(ReferenceBinding::PlaneDefault { layer }) {
                    Some(ReferenceBindingState::Ready) => net,
                    Some(ReferenceBindingState::Split) => {
                        return Err(CommandError::InvalidParams(format!(
                            "Plane default net {net} split. Reaffirm the current net or choose a different active net in Board Setup."
                        )));
                    }
                    state => {
                        let state = state.map_or("missing", ReferenceBindingState::as_str);
                        return Err(CommandError::InvalidParams(format!("Plane default net {net} is {state}. Choose an active net in Board Setup.")));
                    }
                }
            }
        };
        options.validate().map_err(CommandError::InvalidParams)?;
        let [left, top, right, bottom] = view.closed_stock_bounds().map_err(CommandError::InvalidParams)?;
        let points = [
            Point { x_nm: left, y_nm: top },
            Point { x_nm: right, y_nm: top },
            Point { x_nm: right, y_nm: bottom },
            Point { x_nm: left, y_nm: bottom },
        ];
        zones::validate_outline(&points).map_err(CommandError::InvalidParams)?;
        let plan = Self { layer, net, points, options, existing_zone: None };
        let on_layer = view.zones().iter().filter(|zone| zone.layers.contains(&layer));
        let coincident = on_layer.clone().filter(|zone| plan.same_envelope(zone));
        let exact = coincident.clone().filter(|zone| zone.options == plan.options).map(|zone| zone.id).min();
        if exact.is_none()
            && let Some(zone) = coincident.min_by_key(|zone| zone.id)
        {
            return Err(CommandError::InvalidParams(format!(
                "An ordinary zone ({}) already uses this full-board outline and net with different settings. Edit it in Properties instead.",
                zone.id
            )));
        }
        // Retained fill cannot authorize overwriting an authored region: same-net zones may
        // connect pads differently, and another net's islands may be removed before this pours.
        let mut blockers: Vec<_> = on_layer.map(|zone| (zone, view.zone_net_state(zone.net))).collect();
        if let Some(id) = exact
            && blockers.iter().all(|&(_, state)| state == "active")
        {
            return Ok(Self { existing_zone: Some(id), ..plan });
        }
        if !blockers.is_empty() {
            blockers.sort_unstable_by_key(|(zone, _)| zone.id);
            let ids = blockers
                .iter()
                .map(|&(zone, state)| if state == "active" { zone.id.to_string() } else { format!("{} (net {} is {state})", zone.id, zone.net) })
                .collect::<Vec<_>>()
                .join(", ");
            let properties = if blockers.iter().any(|&(_, state)| state != "active") { " Review unresolved zone nets in Properties." } else { "" };
            return Err(CommandError::InvalidParams(format!(
                "Cannot generate a full-board zone on a layer that already has copper zones. In Layout, use Place → Zone to draw the intended regions, or edit ordinary zones with explicit boundaries or holes.{properties} Existing zones: {ids}."
            )));
        }
        if !view.teardrops().is_empty() {
            return Err(CommandError::Unavailable(super::teardrop::UNSUPPORTED.into()));
        }
        zones::validate_addition_capacity(view.zones(), points.len(), 1).map_err(CommandError::InvalidParams)?;
        Ok(plan)
    }

    /// A simple four-corner zone with exactly these points is the same rectangle regardless of
    /// first point or winding. Holes mean a distinct authored region, not a coincident envelope.
    fn same_envelope(&self, zone: &Zone) -> bool {
        zone.layers.contains(&self.layer)
            && zone.net == self.net
            && zone.holes.is_empty()
            && zone.points.len() == self.points.len()
            && self.points.iter().all(|point| zone.points.contains(point))
    }
}

impl Session {
    /// Resolve a fresh, complete review from the same authored snapshot used for Apply. The
    /// digest covers the opening, project/board, expected revision and canonical plan including
    /// resolved options. Preview changes neither history nor derived fill authority.
    fn plane_zone_review(&self, params: &Value) -> Result<PlaneZoneReview, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        // Resolve by UUID value, not spelling: an equivalent uppercase form names the same board.
        let board = params["board"]
            .as_str()
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .ok_or_else(|| CommandError::InvalidParams("Name the physical board to address by UUID.".into()))?;
        let target = project.resolve_board(Some(&board.to_string()))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::InvalidParams("Unknown board.".into()))?;
        let layer =
            serde_json::from_value(params["layer"].clone()).map_err(|error| CommandError::InvalidParams(format!("Invalid layer: {error}")))?;
        let net = params
            .get("net")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| CommandError::InvalidParams(format!("Invalid net: {error}")))?;
        let options = params
            .get("options")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(|error| CommandError::InvalidParams(format!("Invalid zone options: {error}")))?
            .unwrap_or_else(Options::new_zone);
        let plan = PlaneZonePlan::on_board(view, layer, net, options)?;
        // An existing zone that already matches is a no-op even when its imported lines are
        // narrower than the board allows; only a new zone must meet the minimum.
        if plan.existing_zone.is_none() {
            super::zones::require_hatch_width(project, Some(&board.to_string()), plan.options.hatch)?;
        }
        let opening = self.history_root_revision();
        let expected_revision = self.revision();
        let bytes =
            serde_json::to_vec(&(target, opening, expected_revision, &plan)).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        let mut digest = Sha256::new();
        digest.update(b"pcbcraft:plane-zone-review:1\0");
        // Numeric revisions can coincide in independently opened sessions.
        let salt = match self.plane_review_identity.get() {
            Some(existing) => existing,
            None => {
                let proposal_salt = crate::fresh_id()?;
                self.plane_review_identity.get_or_init(|| proposal_salt)
            }
        };
        digest.update(salt.as_bytes());
        digest.update(bytes);
        Ok(PlaneZoneReview {
            project: target.project,
            opening,
            board: target.board,
            expected_revision,
            plan,
            acceptance: format!("{:x}", digest.finalize()),
        })
    }

    /// Preview only an admissible zone; a conflicting or invalid request has nothing to accept.
    pub(crate) fn preview_plane_zone(&self, params: &Value) -> Result<Value, CommandError> {
        Ok(json!(self.plane_zone_review(params)?))
    }

    /// Recompute and check the review, then commit through the ordinary zone transaction. Every
    /// refusal precedes publication. A duplicate is a no-op, and fill inspection neither pours
    /// copper nor lifts explicit Remove pours suppression.
    pub(crate) fn apply_plane_zone(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let mismatch =
            || CommandError::InvalidParams("The full-board zone preview changed or was not accepted. Preview again before applying.".into());
        let acceptance = params["acceptance"].as_str().filter(|token| token.len() == 64).ok_or_else(mismatch)?;
        let review = self.plane_zone_review(params)?;
        if acceptance != review.acceptance {
            return Err(mismatch());
        }
        let plan = review.plan;
        let created = plan.existing_zone.is_none();
        let zone = match plan.existing_zone {
            Some(id) => id,
            None => self.add_zone_to_candidate(
                self.open_project()?.clone(),
                ZoneDraft { layers: vec![plan.layer], net: plan.net, points: plan.points.into(), holes: Vec::new(), options: plan.options },
            )?,
        };
        let target = BoardTarget { project: review.project, board: review.board };
        let fill_state = self.project().and_then(|project| project.board_view(target)).map_or(PlaneZoneFillState::Unavailable, |view| {
            let (_, observation) = view.observe_zone_fill();
            match observation {
                FillObservation::Suppressed => PlaneZoneFillState::Unfilled,
                FillObservation::Pending => PlaneZoneFillState::Pending,
                FillObservation::Ready { fill, .. } if fill.zones.iter().any(|filled| filled.id == zone) => PlaneZoneFillState::Ready,
                _ => PlaneZoneFillState::Unavailable,
            }
        });
        Ok(json!(PlaneZoneChange { revision: self.revision(), zone, created, fill_state }))
    }
}

#[cfg(test)]
mod tests;
