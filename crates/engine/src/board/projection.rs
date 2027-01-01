//! How project inspection lays out board data: the board-addressed `project.boards[]` view,
//! the `project.board` compatibility view, or both. Both views take their placed footprints
//! from [`placed_footprints`], so they never disagree.
use crate::Project;
use serde_json::Value;

/// Which board views a project inspection carries placed footprints in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BoardProjection {
    /// Today's reply: footprints only under the `project.board` compatibility view.
    #[default]
    Compatibility,
    /// Footprints under each `project.boards[]` entry; `project.board` omits its copy.
    Boards,
    /// Footprints under both views, for clients migrating from one to the other.
    Both,
}

impl BoardProjection {
    /// The accepted `board_view` values, in documentation order.
    pub const NAMES: [&'static str; 3] = ["compatibility", "boards", "both"];

    /// Read an optional `board_view` parameter. Null selects [`Self::Compatibility`]; any other
    /// non-string or unknown name is refused with a message listing the accepted values.
    pub fn parse(value: &Value) -> Result<Self, String> {
        match value {
            Value::Null => Ok(Self::default()),
            Value::String(name) if name == "compatibility" => Ok(Self::Compatibility),
            Value::String(name) if name == "boards" => Ok(Self::Boards),
            Value::String(name) if name == "both" => Ok(Self::Both),
            _ => Err(format!("board_view must be one of {}", Self::NAMES.join(", "))),
        }
    }

    /// Whether each `project.boards[]` entry lists its placed footprints.
    pub fn in_boards(self) -> bool {
        self != Self::Compatibility
    }

    /// Whether `project.board` keeps its `footprints` list.
    pub fn in_compatibility(self) -> bool {
        self != Self::Boards
    }
}

/// Inspect the placed footprints of the project's sole physical board in document order.
/// Both board views use these records, so they are identical wherever both appear.
pub(crate) fn placed_footprints(project: &Project, catalog: &crate::library::sources::Catalog) -> Vec<Value> {
    project.board.footprints().iter().map(|footprint| footprint.inspect_with_catalog(project, Some(catalog))).collect()
}

#[cfg(test)]
mod tests {
    use super::BoardProjection;
    use crate::board::track::tests::routed_fixture;
    use serde_json::{Value, json};

    /// Unset and named values select their projection; others are refused.
    #[test]
    fn board_view_parses_known_names_only() {
        assert_eq!(BoardProjection::parse(&Value::Null), Ok(BoardProjection::Compatibility));
        assert_eq!(BoardProjection::parse(&json!("boards")), Ok(BoardProjection::Boards));
        assert_eq!(BoardProjection::parse(&json!("both")), Ok(BoardProjection::Both));
        assert_eq!(BoardProjection::parse(&json!("compatibility")), Ok(BoardProjection::Compatibility));
        assert!(BoardProjection::parse(&json!("board")).is_err());
        assert!(BoardProjection::parse(&json!(true)).is_err());
    }

    /// On a one-board project, `boards[]` lists the same footprints as `project.board`; the
    /// default reply is unchanged and the board-addressed projection drops only the duplicate.
    #[test]
    fn boards_entries_list_the_compatibility_footprints() {
        let session = routed_fixture();
        let default = session.inspect();
        assert_eq!(session.inspect_projected(BoardProjection::Compatibility), default);
        let compatibility = &default["project"]["board"]["footprints"];
        assert!(!compatibility.as_array().unwrap().is_empty());
        assert!(default["project"]["boards"][0].get("footprints").is_none());

        let both = session.inspect_projected(BoardProjection::Both);
        assert_eq!(both["project"]["boards"].as_array().unwrap().len(), 1);
        assert_eq!(&both["project"]["boards"][0]["footprints"], compatibility);
        assert_eq!(&both["project"]["board"]["footprints"], compatibility);

        let boards = session.inspect_projected(BoardProjection::Boards);
        assert_eq!(&boards["project"]["boards"][0]["footprints"], compatibility);
        assert!(boards["project"]["board"].get("footprints").is_none());
        let mut restored = boards.clone();
        restored["project"]["board"]["footprints"] = compatibility.clone();
        restored["project"]["boards"][0].as_object_mut().unwrap().remove("footprints");
        assert_eq!(restored, default, "the projection changes nothing else");
    }
}
