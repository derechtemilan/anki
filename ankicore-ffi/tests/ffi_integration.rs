// Copyright: Anki Software, LLC and contributors
// License: GNU AGPL, version 3 or later; http://www.gnu.org/licenses/agpl.html

use std::collections::HashMap;
use std::ffi::CString;
use std::fs;
use std::ptr;

use anki_proto::backend::BackendError;
use anki_proto::backend::BackendInit;
use anki_proto::card_rendering::rendered_template_node::Value as RenderNodeValue;
use anki_proto::card_rendering::RenderCardResponse;
use anki_proto::card_rendering::RenderExistingCardRequest;
use anki_proto::cards::CardIds;
use anki_proto::collection::CloseCollectionRequest;
use anki_proto::collection::CreateBackupRequest;
use anki_proto::collection::OpChanges;
use anki_proto::collection::OpChangesAfterUndo;
use anki_proto::collection::OpChangesWithId;
use anki_proto::collection::OpenCollectionRequest;
use anki_proto::decks::Deck;
use anki_proto::decks::DeckTreeNode;
use anki_proto::decks::DeckTreeRequest;
use anki_proto::generic;
use anki_proto::import_export::export_limit::Limit;
use anki_proto::import_export::ExportAnkiPackageOptions;
use anki_proto::import_export::ExportAnkiPackageRequest;
use anki_proto::import_export::ExportLimit;
use anki_proto::media::AddMediaFileRequest;
use anki_proto::notes::AddNoteRequest;
use anki_proto::notes::AddNotesRequest;
use anki_proto::notes::AddNotesResponse;
use anki_proto::notes::Note;
use anki_proto::notes::NoteId;
use anki_proto::notes::UpdateNotesRequest;
use anki_proto::notetypes::NotetypeId;
use anki_proto::search::SearchRequest;
use anki_proto::search::SearchResponse;
use anki_proto_gen::descriptors_path;
use anki_proto_gen::get_services;
use ankicore_ffi::apkg_inspect::ApkgInspection;
use ankicore_ffi::apkg_inspect::ApkgPackageVersion;
use ankicore_ffi::ffi::ankicore_backend_free;
use ankicore_ffi::ffi::ankicore_backend_new;
use ankicore_ffi::ffi::ankicore_backend_run_command;
use ankicore_ffi::ffi::ankicore_buffer_free;
use ankicore_ffi::ffi::ankicore_buildhash;
use ankicore_ffi::ffi::ankicore_init_logging;
use ankicore_ffi::ffi::ankicore_inspect_apkg;
use ankicore_ffi::ffi::ankicore_version;
use ankicore_ffi::ffi::AnkiCoreBackend;
use ankicore_ffi::ffi::AnkiCoreBuffer;
use ankicore_ffi::ffi::AnkiCoreResult;
use ankicore_ffi::ffi::AnkiCoreStatus;
use prost::Message;
use prost_reflect::DescriptorPool;
use tempfile::tempdir;

struct ServiceRegistry {
    methods: HashMap<String, (u32, u32)>,
}

impl ServiceRegistry {
    fn load() -> Self {
        let bytes = fs::read(descriptors_path()).expect("descriptors.bin exists");
        let pool = DescriptorPool::decode(bytes.as_slice()).expect("valid DescriptorPool");
        let (_, services) = get_services(&pool);
        let mut methods = HashMap::new();
        for service in services {
            if ["BackendAnkidroidService", "BackendFrontendService"]
                .contains(&service.name.as_str())
            {
                continue;
            }
            for method in service.all_methods() {
                methods.insert(
                    method.name.clone(),
                    (service.index as u32, method.index as u32),
                );
            }
        }
        Self { methods }
    }

    fn get(&self, method_name: &str) -> (u32, u32) {
        *self
            .methods
            .get(method_name)
            .unwrap_or_else(|| panic!("unknown backend method '{method_name}'"))
    }
}

fn buffer_to_vec_and_free(buf: AnkiCoreBuffer) -> Vec<u8> {
    let bytes = if buf.ptr.is_null() || buf.len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(buf.ptr, buf.len) }.to_vec()
    };
    unsafe { ankicore_buffer_free(buf) };
    bytes
}

struct TestBackend {
    ptr: *mut AnkiCoreBackend,
    registry: ServiceRegistry,
}

impl TestBackend {
    fn new(preferred_langs: Vec<String>) -> Self {
        let init = BackendInit {
            preferred_langs,
            locale_folder_path: String::new(),
            server: false,
        };
        let init_bytes = init.encode_to_vec();
        let mut out_err = AnkiCoreResult {
            status: AnkiCoreStatus::Ok,
            data: AnkiCoreBuffer::empty(),
        };
        let ptr =
            unsafe { ankicore_backend_new(init_bytes.as_ptr(), init_bytes.len(), &mut out_err) };
        assert_eq!(out_err.status, AnkiCoreStatus::Ok);
        let _ = buffer_to_vec_and_free(out_err.data);
        assert!(!ptr.is_null());

        Self {
            ptr,
            registry: ServiceRegistry::load(),
        }
    }

    fn run_raw(&self, method_name: &str, input: &[u8]) -> (AnkiCoreStatus, Vec<u8>) {
        let (service, method) = self.registry.get(method_name);
        let input_ptr = if input.is_empty() {
            ptr::null()
        } else {
            input.as_ptr()
        };
        let res = unsafe {
            ankicore_backend_run_command(self.ptr, service, method, input_ptr, input.len())
        };
        let bytes = buffer_to_vec_and_free(res.data);
        (res.status, bytes)
    }

    fn call<In: Message, Out: Message + Default>(&self, method_name: &str, input: &In) -> Out {
        let in_bytes = input.encode_to_vec();
        let (status, out_bytes) = self.run_raw(method_name, &in_bytes);
        if status != AnkiCoreStatus::Ok {
            if status == AnkiCoreStatus::BackendError {
                let err = BackendError::decode(out_bytes.as_slice()).unwrap();
                panic!("backend method '{method_name}' failed: {err:?}");
            }
            panic!(
                "backend method '{method_name}' failed with status {status:?}: {}",
                String::from_utf8_lossy(&out_bytes)
            );
        }
        Out::decode(out_bytes.as_slice()).expect("decode protobuf output")
    }

    fn call_empty_in<Out: Message + Default>(&self, method_name: &str) -> Out {
        let (status, out_bytes) = self.run_raw(method_name, &[]);
        assert_eq!(
            status,
            AnkiCoreStatus::Ok,
            "method '{method_name}' failed: {}",
            String::from_utf8_lossy(&out_bytes)
        );
        Out::decode(out_bytes.as_slice()).expect("decode protobuf output")
    }

    fn call_empty_out<In: Message>(&self, method_name: &str, input: &In) {
        let _: generic::Empty = self.call(method_name, input);
    }

    fn open_temp_collection(&self, dir: &std::path::Path) {
        let req = OpenCollectionRequest {
            collection_path: dir.join("collection.anki2").to_string_lossy().into_owned(),
            media_folder_path: dir.join("collection.media").to_string_lossy().into_owned(),
            media_db_path: dir
                .join("collection.media.db2")
                .to_string_lossy()
                .into_owned(),
        };
        self.call_empty_out("open_collection", &req);
    }
}

impl Drop for TestBackend {
    fn drop(&mut self) {
        unsafe { ankicore_backend_free(self.ptr) };
    }
}

#[test]
fn c_abi_end_to_end_lifecycle_and_single_step_undo() {
    let version = String::from_utf8(buffer_to_vec_and_free(ankicore_version())).unwrap();
    assert!(!version.is_empty());

    let buildhash = String::from_utf8(buffer_to_vec_and_free(ankicore_buildhash())).unwrap();
    assert!(!buildhash.is_empty());

    let log_res = unsafe { ankicore_init_logging(ptr::null()) };
    assert_eq!(log_res.status, AnkiCoreStatus::Ok);
    let _ = buffer_to_vec_and_free(log_res.data);

    let dir = tempdir().unwrap();
    let backend = TestBackend::new(vec!["de".into(), "en".into()]);
    backend.open_temp_collection(dir.path());

    // Read deck tree with empty input (null pointer allowed for 0 length)
    let tree: DeckTreeNode = backend.call("deck_tree", &DeckTreeRequest { now: 0 });
    assert!(!tree.children.is_empty());

    // Create custom nested deck
    let mut new_deck: Deck = backend.call_empty_in("new_deck");
    new_deck.name = "Medizin::Anatomie".into();
    let deck_added: OpChangesWithId = backend.call("add_deck", &new_deck);
    assert!(deck_added.id > 0);

    // Look up German stock Basic notetype ("Einfach") by name via GetNotetypeIdByName
    let basic_id: NotetypeId = backend.call(
        "get_notetype_id_by_name",
        &generic::String {
            val: "Einfach".into(),
        },
    );
    assert!(basic_id.ntid > 0);

    // Begin single undoable Agent Changeset
    let undo_step: generic::UInt32 = backend.call(
        "add_custom_undo_entry",
        &generic::String {
            val: "Agent Changeset".into(),
        },
    );

    // Add 2 notes in batch
    let mut note1: Note = backend.call("new_note", &basic_id);
    note1.fields = vec!["Cor".into(), "Herz".into()];
    note1.tags = vec!["anatomie".into()];

    let mut note2: Note = backend.call("new_note", &basic_id);
    note2.fields = vec!["Pulmo".into(), "Lunge".into()];
    note2.tags = vec!["anatomie".into()];

    let added: AddNotesResponse = backend.call(
        "add_notes",
        &AddNotesRequest {
            requests: vec![
                AddNoteRequest {
                    note: Some(note1),
                    deck_id: deck_added.id,
                },
                AddNoteRequest {
                    note: Some(note2),
                    deck_id: deck_added.id,
                },
            ],
        },
    );
    assert_eq!(added.nids.len(), 2);

    // Update one note inside the same changeset
    let mut loaded_note1: Note = backend.call("get_note", &NoteId { nid: added.nids[0] });
    loaded_note1.fields[1] = "Das Herz".into();
    let _: OpChanges = backend.call(
        "update_notes",
        &UpdateNotesRequest {
            notes: vec![loaded_note1],
            skip_undo_entry: false,
        },
    );

    // Merge all changes into one undo entry
    let _: OpChanges = backend.call("merge_undo_entries", &undo_step);

    // Verify search finds both notes
    let search_before_undo: SearchResponse = backend.call(
        "search_notes",
        &SearchRequest {
            search: "tag:anatomie".into(),
            order: None,
        },
    );
    assert_eq!(search_before_undo.ids.len(), 2);

    // Verify card rendering returns HTML for question and answer
    let card_ids: CardIds = backend.call("cards_of_note", &NoteId { nid: added.nids[0] });
    assert_eq!(card_ids.cids.len(), 1);
    let rendered: RenderCardResponse = backend.call(
        "render_existing_card",
        &RenderExistingCardRequest {
            card_id: card_ids.cids[0],
            browser: false,
            partial_render: false,
        },
    );
    let q_html: String = rendered
        .question_nodes
        .iter()
        .filter_map(|n| match &n.value {
            Some(RenderNodeValue::Text(t)) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    let a_html: String = rendered
        .answer_nodes
        .iter()
        .filter_map(|n| match &n.value {
            Some(RenderNodeValue::Text(t)) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert!(q_html.contains("Cor"));
    assert!(a_html.contains("Das Herz"));

    // Create backup before undo
    let backup_dir = dir.path().join("backups");
    fs::create_dir_all(&backup_dir).unwrap();
    let backup_created: generic::Bool = backend.call(
        "create_backup",
        &CreateBackupRequest {
            backup_folder: backup_dir.to_string_lossy().into_owned(),
            force: true,
            wait_for_completion: true,
        },
    );
    assert!(backup_created.val);

    // Undo reverts the ENTIRE merged changeset in a single step
    let undone: OpChangesAfterUndo = backend.call_empty_in("undo");
    assert_eq!(undone.operation, "Agent Changeset");

    let search_after_undo: SearchResponse = backend.call(
        "search_notes",
        &SearchRequest {
            search: "tag:anatomie".into(),
            order: None,
        },
    );
    assert_eq!(search_after_undo.ids.len(), 0);

    backend.call_empty_out(
        "close_collection",
        &CloseCollectionRequest {
            downgrade_to_schema11: false,
        },
    );
}

#[test]
fn c_abi_error_handling_and_null_safety() {
    // Freeing empty buffer and null backend is safe
    unsafe {
        ankicore_buffer_free(AnkiCoreBuffer::empty());
        ankicore_backend_free(ptr::null_mut());
    }

    // Null backend pointer -> InvalidArgument
    let null_res = unsafe { ankicore_backend_run_command(ptr::null(), 0, 0, ptr::null(), 0) };
    assert_eq!(null_res.status, AnkiCoreStatus::InvalidArgument);
    let msg = String::from_utf8(buffer_to_vec_and_free(null_res.data)).unwrap();
    assert!(msg.contains("null"));

    // Non-null length with null pointer -> InvalidArgument
    let backend = TestBackend::new(vec!["en".into()]);
    let bad_buf_res = unsafe { ankicore_backend_run_command(backend.ptr, 0, 0, ptr::null(), 16) };
    assert_eq!(bad_buf_res.status, AnkiCoreStatus::InvalidArgument);
    let _ = buffer_to_vec_and_free(bad_buf_res.data);

    // Invalid service index -> BackendError decodable via protobuf
    let bad_service = unsafe { ankicore_backend_run_command(backend.ptr, 9999, 0, ptr::null(), 0) };
    assert_eq!(bad_service.status, AnkiCoreStatus::BackendError);
    let err_bytes = buffer_to_vec_and_free(bad_service.data);
    let decoded = BackendError::decode(err_bytes.as_slice()).unwrap();
    assert!(!decoded.message.is_empty());

    // Invalid UTF-8 in logging path -> InvalidArgument
    let invalid_utf8 = [0xFFu8, 0x00u8];
    let log_err = unsafe { ankicore_init_logging(invalid_utf8.as_ptr().cast()) };
    assert_eq!(log_err.status, AnkiCoreStatus::InvalidArgument);
    let _ = buffer_to_vec_and_free(log_err.data);

    // Missing file for apkg inspection -> InternalError
    let missing_path = CString::new("/nonexistent/path/missing.apkg").unwrap();
    let inspect_err = unsafe { ankicore_inspect_apkg(missing_path.as_ptr()) };
    assert_eq!(inspect_err.status, AnkiCoreStatus::InternalError);
    let inspect_msg = String::from_utf8(buffer_to_vec_and_free(inspect_err.data)).unwrap();
    assert!(!inspect_msg.is_empty());
}

#[test]
fn apkg_inspect_reads_latest_and_legacy_packages_via_c_abi() {
    let dir = tempdir().unwrap();
    let backend = TestBackend::new(vec!["en".into()]);
    backend.open_temp_collection(dir.path());

    // Create custom deck "Medizin::Anatomie"
    let mut deck: Deck = backend.call_empty_in("new_deck");
    deck.name = "Medizin::Anatomie".into();
    let deck_added: OpChangesWithId = backend.call("add_deck", &deck);

    // Lookup Basic and Cloze notetypes
    let basic_id: NotetypeId = backend.call(
        "get_notetype_id_by_name",
        &generic::String {
            val: "Basic".into(),
        },
    );
    let cloze_id: NotetypeId = backend.call(
        "get_notetype_id_by_name",
        &generic::String {
            val: "Cloze".into(),
        },
    );

    // Add a media file and reference it from a note
    let media_name: generic::String = backend.call(
        "add_media_file",
        &AddMediaFileRequest {
            desired_name: "diagram.png".into(),
            data: vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
        },
    );
    assert_eq!(media_name.val, "diagram.png");

    let mut basic_note: Note = backend.call("new_note", &basic_id);
    basic_note.fields = vec![
        "Ventrikel <img src=\"diagram.png\">".into(),
        "Herzkammer".into(),
    ];

    let mut cloze_note: Note = backend.call("new_note", &cloze_id);
    cloze_note.fields = vec![
        "Die {{c1::Aorta}} entspringt dem linken Ventrikel.".into(),
        "Gefäßsystem".into(),
    ];

    let _: AddNotesResponse = backend.call(
        "add_notes",
        &AddNotesRequest {
            requests: vec![
                AddNoteRequest {
                    note: Some(basic_note),
                    deck_id: deck_added.id,
                },
                AddNoteRequest {
                    note: Some(cloze_note),
                    deck_id: deck_added.id,
                },
            ],
        },
    );

    let latest_apkg = dir.path().join("latest.apkg");
    let legacy_apkg = dir.path().join("legacy.apkg");

    for (path, legacy) in [(&latest_apkg, false), (&legacy_apkg, true)] {
        let exported: generic::UInt32 = backend.call(
            "export_anki_package",
            &ExportAnkiPackageRequest {
                out_path: path.to_string_lossy().into_owned(),
                options: Some(ExportAnkiPackageOptions {
                    with_scheduling: false,
                    with_deck_configs: true,
                    with_media: true,
                    legacy,
                }),
                limit: Some(ExportLimit {
                    limit: Some(Limit::WholeCollection(generic::Empty {})),
                }),
            },
        );
        assert_eq!(exported.val, 2);
    }

    backend.call_empty_out(
        "close_collection",
        &CloseCollectionRequest {
            downgrade_to_schema11: false,
        },
    );

    for (path, expected_version) in [
        (&latest_apkg, ApkgPackageVersion::Latest),
        (&legacy_apkg, ApkgPackageVersion::Legacy2),
    ] {
        let c_path = CString::new(path.to_string_lossy().as_ref()).unwrap();
        let res = unsafe { ankicore_inspect_apkg(c_path.as_ptr()) };
        assert_eq!(res.status, AnkiCoreStatus::Ok);
        let json_bytes = buffer_to_vec_and_free(res.data);
        let inspection: ApkgInspection =
            serde_json::from_slice(&json_bytes).expect("valid ApkgInspection JSON");

        assert_eq!(inspection.package_version, expected_version);
        assert_eq!(inspection.note_count, 2);
        assert_eq!(inspection.card_count, 2);
        assert_eq!(inspection.media_count, 1);
        assert!(inspection.media_total_bytes >= 8);
        assert_eq!(inspection.sample_media_names, vec!["diagram.png"]);
        assert!(!inspection.has_scheduling);

        let deck_names: Vec<&str> = inspection.decks.iter().map(|d| d.name.as_str()).collect();
        assert!(
            deck_names.contains(&"Medizin::Anatomie"),
            "missing Medizin::Anatomie in {deck_names:?}"
        );

        let basic_nt = inspection
            .notetypes
            .iter()
            .find(|nt| nt.kind == "normal" && nt.note_count == 1)
            .expect("normal notetype summary");
        assert_eq!(basic_nt.field_names, vec!["Front", "Back"]);

        let cloze_nt = inspection
            .notetypes
            .iter()
            .find(|nt| nt.kind == "cloze" && nt.note_count == 1)
            .expect("cloze notetype summary");
        assert_eq!(cloze_nt.field_names, vec!["Text", "Back Extra"]);
    }
}

#[test]
fn swift_codegen_checks_against_checked_in_file() {
    let generated =
        ankicore_ffi::swift_gen::generate_swift_from_descriptors_file(&descriptors_path())
            .expect("generate swift from descriptors");
    let checked_in = include_str!("../swift/AnkiBackendGenerated.swift");
    assert_eq!(
        generated, checked_in,
        "ankicore-ffi/swift/AnkiBackendGenerated.swift is out of date"
    );
}
