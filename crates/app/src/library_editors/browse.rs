//! **Library › Browse** shows the shared Parts Library beside a symbol or footprint document
//! and selects the document's library item when the catalog has it (#619). The document, its
//! pane and its unsaved edits stay as they are.
use super::*;
use crate::ViewId;
use pcbcraft_chrome::workspace::Placement;
use pcbcraft_engine::library::sources::{self, Key};

impl PcbApp {
    /// Show Parts Library beside the definition document in `view` and select that document's
    /// item there. An existing Parts Library pane in the same window is reused, but never a tab
    /// in `view`'s own pane, since showing it would hide the document; otherwise a new pane
    /// opens beside `view`. Either way Home is left. Fails when `view` shows no symbol or
    /// footprint document.
    pub(crate) fn browse_library_beside(&mut self, ctx: &Context, view: ViewId) -> Result<(), String> {
        let document = self.views.view(view).and_then(|target| target.definition).ok_or("Choose a Symbol or Footprint Editor pane first.")?;
        let (source, key) = self.browse_target(document)?;
        let host = self.views.owner(view).ok_or("Unknown view ID")?;
        let layout = self.views.hosts.get(&host).map(|host| &host.layout);
        let own_pane = layout.and_then(|layout| layout.group(view)).map(|group| group.views()).unwrap_or_default();
        let existing =
            layout.map(|layout| layout.views()).unwrap_or_default().into_iter().find(|id| {
                !own_pane.contains(id) && self.views.view(*id).is_some_and(|target| target.library.is_some() && target.definition.is_none())
            });
        let library = match existing {
            Some(pane) => {
                self.library_editors.focus(None)?;
                self.home = false;
                if host == self.views.host {
                    self.activate_editor(ctx, pane);
                }
                pane
            }
            None => self.place_library_view(ctx, view, Placement::Beside)?,
        };
        if let Some(state) = self.views.view_mut(library).and_then(|target| target.library.as_mut()) {
            state.show_item(source, key);
        }
        self.repaint_editors(ctx);
        Ok(())
    }

    /// Where Browse points for `document`: the source and exact item of its library identity.
    /// Sources are searched in order: the document's publish source first, then the other
    /// loaded sources in catalog order. The first source holding the document's published
    /// revision wins; without one, the first source holding the identity, with its latest
    /// revision. Conflicting (quarantined) revisions are never chosen. A document whose
    /// identity no loaded source holds, such as a new draft, points at its publish source with
    /// nothing selected, or at nothing.
    fn browse_target(&self, document: u64) -> Result<(Option<String>, Option<Key>), String> {
        let doc = self.library_editors.documents.get(&document).ok_or("Unknown library document ID.")?;
        let item = doc.session.snapshot();
        let kind = if item.kind == Kind::Symbol { sources::Kind::Symbol } else { sources::Kind::Footprint };
        let revision = doc.session.published().map(|address| address.revision);
        let catalog = self.session.libraries();
        let loaded = catalog.inspect();
        let others = loaded.as_array().into_iter().flatten().filter_map(|entry| entry["source"].as_str().map(str::to_owned));
        let candidates: Vec<String> = doc.publish_source.clone().into_iter().chain(others).collect();
        let matching = |source: &str| {
            catalog
                .source_items(source)
                .iter()
                .filter(|candidate| candidate.key.kind == kind && candidate.key.library == item.library && candidate.key.id == item.id)
                .filter(|candidate| !catalog.conflicting(&candidate.key))
                .map(|candidate| candidate.key.clone())
                .collect::<Vec<_>>()
        };
        if let Some(revision) = revision {
            for source in &candidates {
                if let Some(key) = matching(source).into_iter().find(|key| key.revision == revision) {
                    return Ok((Some(source.clone()), Some(key)));
                }
            }
        }
        for source in &candidates {
            if let Some(key) = matching(source).into_iter().max_by_key(|key| key.revision) {
                return Ok((Some(source.clone()), Some(key)));
            }
        }
        Ok((doc.publish_source.clone(), None))
    }
}
