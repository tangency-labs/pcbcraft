//! A reopened project must retain every unrelated class assignment after class removal.
use super::*;
use crate::{CommandError, class_references::ClassReference, net_classes};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Default)]
struct Events(AtomicUsize);

impl crate::edits::EditObserver for Events {
    fn opened(&self, _: Arc<crate::Project>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    fn committed(&self, _: crate::edits::CommittedEdit) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// Allocate class identities through the shared authored command path.
fn definition(s: &mut Session, name: &str) -> Uuid {
    apply(s, net_classes::CREATE, json!({"name":name,"rules":{}}));
    s.project().unwrap().net_classes().definitions.iter().find(|class| class.name == name).unwrap().id
}

/// Rebind a net from a reopened project without renaming it or changing the other net's
/// assignment. Previews and refusals change nothing; Undo and Redo preserve bytes.
#[test]
fn removal_preserves_unrelated_assignments_after_reopen() {
    for board in [false, true] {
        let (mut s, _) = circuit(0, board);
        for (index, name) in ["VBUS", "VBUS_IN"].into_iter().enumerate() {
            apply(&mut s, crate::net_labels::ADD, json!({"name":name,"style":"local","x_nm":index as i64*25_400_000,"y_nm":0}));
        }
        let old = definition(&mut s, "Old");
        let replacement = definition(&mut s, "Replacement");
        let kept = definition(&mut s, "Kept");
        // Named labels register their nets on authoring, so both have persistent addresses.
        let ids: Vec<_> = s.project().unwrap().net_registry.records.iter().map(|record| record.id).collect();
        assert_eq!(ids.len(), 2);
        let p = s.project().unwrap();
        let targets: Vec<_> = ids.iter().map(|net| json!({"kind":"persistent","project":p.id(),"scope":fixture_scope(p,board),"net":net})).collect();
        apply(&mut s, SET_CLASSES, json!({"target":targets[0],"classes":[old, kept]}));
        apply(&mut s, SET_CLASSES, json!({"target":targets[1],"classes":[kept]}));
        round_trip(&s);
        let before = encode_documents(s.snapshot().unwrap()).unwrap();
        let source = decode_documents(&before).unwrap();
        let with_old: Vec<_> = source
            .net_registry
            .records
            .iter()
            .filter(|record| record.class_bindings.iter().any(|binding| binding.class == old))
            .map(|record| record.id)
            .collect();
        assert_eq!(with_old.len(), 1);
        s.open_snapshot(source.clone());
        let events = Arc::new(Events::default());
        s.observe_edits(Some(events.clone()));
        assert_eq!(events.0.load(Ordering::SeqCst), 1);
        let revision = s.revision();
        let inspection = s.inspect();
        let references = vec![ClassReference::NetAssignment {
            address: NetAddress { project: source.id(), scope: fixture_scope(&source, board), net: with_old[0] },
        }];
        let preview = json!({"class":old,"dry_run":true,"expected_revision":revision});
        assert_eq!(s.execute(net_classes::REMOVE, &preview).unwrap(), json!({"revision":revision,"references":references}));
        assert_eq!(s.apply(net_classes::REMOVE, &preview).unwrap(), revision);
        let invalid = json!({"class":old,"rebind":old,"expected_revision":revision});
        for execute in [false, true] {
            let error =
                if execute { s.execute(net_classes::REMOVE, &invalid).unwrap_err() } else { s.apply(net_classes::REMOVE, &invalid).unwrap_err() };
            assert_eq!(error, CommandError::InvalidParams("Choose a different existing replacement class.".into()));
            assert!(Arc::ptr_eq(&source, &s.snapshot().unwrap()));
            assert_eq!(s.revision(), revision);
            assert_eq!(s.inspect(), inspection);
            assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
            assert!(s.undo.is_empty() && s.redo.is_empty());
            assert_eq!(events.0.load(Ordering::SeqCst), 1, "no commit or replacement-root notification");
        }
        s.execute(net_classes::REMOVE, &json!({"class":old,"rebind":replacement,"expected_revision":revision})).unwrap();
        assert_eq!(s.revision(), revision + 1);
        assert_eq!(s.undo.len(), 1);
        assert!(s.redo.is_empty());
        let mut registry = (*source.net_registry).clone();
        for record in Arc::make_mut(&mut registry.records) {
            for binding in &mut record.class_bindings {
                if binding.class == old {
                    binding.class = replacement;
                }
            }
            record.class_bindings.sort();
        }
        assert_eq!(s.project().unwrap().net_registry.as_ref(), &registry);
        assert_eq!(
            s.project().unwrap().net_classes().definitions,
            source.net_classes().definitions.iter().filter(|class| class.id != old).cloned().collect::<Vec<_>>()
        );
        round_trip(&s);
        let after = encode_documents(s.snapshot().unwrap()).unwrap();
        apply(&mut s, "edit.undo", json!({}));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), before);
        apply(&mut s, "edit.redo", json!({}));
        assert_eq!(encode_documents(s.snapshot().unwrap()).unwrap(), after);
    }
}
