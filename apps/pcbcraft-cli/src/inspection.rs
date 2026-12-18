//! Read-only board/1 queries on the headless session's current snapshot.
use super::{CliHeadless, ErrorCode, Failure, Value, check_reply_size, json, picture_board, picture_params};
use pcbcraft_app::board_snapshot::{
    Thickness, drill_centres, measure,
    section::{Axis, Keep, Plane},
    section_board,
};

pub(super) const MEASURE: &str = "pcb.measure_drills";
pub(super) const SECTION: &str = "pcb.section_board";
const MAX_POINTS: usize = 4096;

pub(super) fn descriptors() -> [Value; 2] {
    let board = json!({"type":"string", "description":"Board UUID; defaults to the sole board"});
    [
        json!({
            "id":MEASURE, "title":"Measure Drill Centres",
            "summary":"List sorted top-face drill centres in board/1 nm, or measure a path by zero-based centre indices. Read-only.",
            "params":{"type":"object","additionalProperties":false,"properties":{
                "board":board,"indices":{"type":"array","items":{"type":"integer","minimum":0},"minItems":2,"maxItems":MAX_POINTS}
            }}
        }),
        json!({
            "id":SECTION, "title":"Section 3D Board",
            "summary":"Intersect the display substrate and available placed model meshes in board/1 nm. Report whether each body has vertices on the kept side. Read-only, not a clearance check.",
            "params":{"type":"object","additionalProperties":false,"required":["axis","offset_nm","keep"],"properties":{
                "board":board,"axis":{"type":"string","enum":["x","y","z"]},"offset_nm":{"type":"integer"},
                "tilt_deg":{"type":"number","minimum":-89,"maximum":89,"default":0},"keep":{"type":"string","enum":["positive","negative"]}
            }}
        }),
    ]
}

fn invalid(message: &str) -> Failure {
    Failure::new(ErrorCode::InvalidParams, message)
}

impl CliHeadless {
    pub(super) fn inspect_board(&self, command: &str, request: &Value) -> Result<Value, Failure> {
        let known: &[&str] = if command == MEASURE { &["board", "indices"] } else { &["board", "axis", "offset_nm", "tilt_deg", "keep"] };
        let params = picture_params(command, request, known)?;
        let project = self.inner.project().ok_or_else(|| Failure::new(ErrorCode::Unavailable, "no project is open"))?;
        let target = picture_board(&project, &params)?;
        let mut reply = if command == MEASURE {
            let board = project.board_view(target).ok_or_else(|| Failure::new(ErrorCode::NotFound, "unknown board"))?;
            let centres = drill_centres(board);
            if let Some(indices) = params.get("indices") {
                let indices =
                    indices.as_array().filter(|a| (2..=MAX_POINTS).contains(&a.len())).ok_or_else(|| invalid("expected 2 to 4096 drill indices"))?;
                let points = indices
                    .iter()
                    .map(|index| {
                        index
                            .as_u64()
                            .and_then(|n| usize::try_from(n).ok())
                            .and_then(|i| centres.get(i))
                            .copied()
                            .ok_or_else(|| invalid("invalid drill index"))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let path = measure::Path::through(&points);
                let legs: Vec<_> = path.legs.iter().map(|leg| json!({"nm":leg.nm(),"label":leg.mm_label()})).collect();
                json!({"points_nm":points,"legs":legs,"total_nm":path.total_nm(),"total_label":path.total_mm_label()})
            } else {
                if centres.len() > 100_000 {
                    return Err(Failure::new(ErrorCode::CapExceeded, "more than 100000 centres; request a path by index"));
                }
                json!({"centres_nm":centres})
            }
        } else {
            let axis = match params.get("axis").and_then(Value::as_str) {
                Some("x") => Axis::X,
                Some("y") => Axis::Y,
                Some("z") => Axis::Z,
                _ => return Err(invalid("expected axis x, y or z")),
            };
            let keep = match params.get("keep").and_then(Value::as_str) {
                Some("positive") => Keep::Positive,
                Some("negative") => Keep::Negative,
                _ => return Err(invalid("expected keep positive or negative")),
            };
            let offset = params.get("offset_nm").and_then(Value::as_i64).ok_or_else(|| invalid("expected integer offset_nm"))?;
            let tilt = params.get("tilt_deg").map_or(Some(0.), Value::as_f64).ok_or_else(|| invalid("expected numeric tilt_deg"))?;
            let plane = Plane::new(axis, offset, tilt, keep).map_err(|e| invalid(&e.to_string()))?;
            let (thickness, cuts, skipped) = section_board(&project, target, plane).map_err(|e| Failure::new(ErrorCode::Unavailable, e))?;
            let bodies: Vec<_> = cuts
                .into_iter()
                .enumerate()
                .map(|(index, cut)| {
                    json!({
                        "body":index,"segments_nm":cut.segments_nm,"has_kept_vertices":cut.has_kept_vertices
                    })
                })
                .collect();
            json!({"bodies":bodies,"skipped_models":skipped,"thickness_nm":thickness.nm(),"nominal_thickness":thickness == Thickness::NominalFallback})
        };
        reply["board"] = json!(target.board);
        check_reply_size(&reply).map_err(|_| Failure::new(ErrorCode::CapExceeded, "inspection exceeds the MCP reply limit"))?;
        Ok(reply)
    }
}
