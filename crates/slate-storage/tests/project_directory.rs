//! SLA-57 acceptance tests: all seven asset kinds catalogued with source,
//! permissions, tags, and content hashes; durability across reopen; two
//! shorts resolving the same recurring character; revision distinction;
//! kind, tag, and text search (with `%` and `_` treated as literal text);
//! strict cross-project isolation; conflict and immutability.

use slate_domain::{ContentHash, ProjectId, Revision, ShortId};
use slate_storage::project_directory::{
    AssetSource, DirectoryAssetKind, DirectoryError, DirectoryQuery,
};
use slate_storage::{sha256_hex, DirectoryEntry, ProjectDirectoryStore, UsagePermissions};
use std::path::PathBuf;

fn temp_db(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slate-directory-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("directory.sqlite")
}

fn project(id: &str) -> ProjectId {
    ProjectId::new(id.to_string()).unwrap()
}

fn short(id: &str) -> ShortId {
    ShortId::new(id.to_string()).unwrap()
}

fn hash_of(seed: &str) -> ContentHash {
    ContentHash::new(sha256_hex(seed.as_bytes())).unwrap()
}

fn source(reference: &str) -> AssetSource {
    AssetSource {
        origin_kind: "creator-upload".to_string(),
        reference: reference.to_string(),
        license_or_terms: "project-owned; shorts and commercial export allowed".to_string(),
    }
}

fn perms() -> UsagePermissions {
    UsagePermissions {
        allow_in_shorts: true,
        allow_commercial_export: true,
        restrictions: vec!["credit-the-creator".to_string()],
    }
}

#[allow(clippy::too_many_arguments)]
fn entry(
    proj: &ProjectId,
    asset_id: &str,
    kind: DirectoryAssetKind,
    revision: u64,
    title: &str,
    summary: &str,
    tags: &[&str],
    hash_seed: &str,
) -> DirectoryEntry {
    DirectoryEntry {
        project_id: proj.clone(),
        asset_id: asset_id.to_string(),
        kind,
        revision: Revision::new(revision),
        title: title.to_string(),
        summary: summary.to_string(),
        source: source(&format!("refs/{asset_id}")),
        usage_permissions: perms(),
        tags: tags.iter().map(|t| t.to_string()).collect(),
        content_hash: hash_of(hash_seed),
        created_at_ms: 1_700_000_000_000,
    }
}

fn mara_rev1(proj: &ProjectId) -> DirectoryEntry {
    entry(
        proj,
        "char-mara",
        DirectoryAssetKind::Character,
        1,
        "Mara lead",
        "Recurring lead character with a blue jacket",
        &["Recurring", "LEAD", "lead"],
        "mara-def-v1",
    )
}

fn is_not_found(err: &DirectoryError) -> bool {
    matches!(err, DirectoryError::NotFound { .. })
}

#[test]
fn catalogs_all_seven_kinds_and_survives_reopen() {
    let db = temp_db("kinds");
    let proj = project("project-a");
    let kinds: [(DirectoryAssetKind, &str, &str); 7] = [
        (
            DirectoryAssetKind::Concept,
            "concept-core-idea",
            "Core idea",
        ),
        (
            DirectoryAssetKind::VisualReference,
            "ref-mood-board",
            "Mood board reference",
        ),
        (DirectoryAssetKind::Character, "char-mara", "Mara lead"),
        (
            DirectoryAssetKind::Environment,
            "set-workshop",
            "Workshop set",
        ),
        (DirectoryAssetKind::Prop, "prop-brass-key", "Brass key prop"),
        (
            DirectoryAssetKind::Voice,
            "voice-mara-warm",
            "Mara warm voice",
        ),
        (
            DirectoryAssetKind::SkillPackage,
            "skill-setup",
            "Chunk zero setup skill",
        ),
    ];
    let mut expected: Vec<DirectoryEntry> = Vec::new();
    {
        let store = ProjectDirectoryStore::open(&db).unwrap();
        for (kind, asset_id, title) in &kinds {
            let item = entry(
                &proj,
                asset_id,
                *kind,
                1,
                title,
                "catalogued asset summary",
                &["Catalog", "shared"],
                &format!("seed-{asset_id}"),
            );
            let stored = store.register(&item).unwrap();
            assert_eq!(stored.kind, *kind);
            assert_eq!(stored.content_hash, hash_of(&format!("seed-{asset_id}")));
            let mut want = item.clone();
            want.tags = vec!["catalog".to_string(), "shared".to_string()];
            assert_eq!(stored, want);
            expected.push(want);
        }
        // Reopen the same SQLite file in a fresh handle and verify durability.
        let reopened = ProjectDirectoryStore::open(&db).unwrap();
        for want in &expected {
            let got = reopened
                .get_revision(&proj, &want.asset_id, Revision::new(1))
                .unwrap();
            assert_eq!(&got, want);
            assert_eq!(got.source.reference, want.source.reference);
            assert_eq!(
                got.usage_permissions.allow_commercial_export,
                want.usage_permissions.allow_commercial_export
            );
            assert_eq!(
                got.usage_permissions.restrictions,
                want.usage_permissions.restrictions
            );
        }
        let all = reopened.search(&proj, &DirectoryQuery::default()).unwrap();
        assert_eq!(all.len(), 7);
        for (kind, asset_id, _) in &kinds {
            let by_kind = reopened
                .search(&proj, &DirectoryQuery::new().with_kind(*kind))
                .unwrap();
            assert_eq!(by_kind.len(), 1);
            assert_eq!(by_kind[0].asset_id, *asset_id);
        }
    }
}

#[test]
fn two_shorts_resolve_the_same_recurring_character() {
    let db = temp_db("two-shorts");
    let store = ProjectDirectoryStore::open(&db).unwrap();
    let proj = project("project-a");
    let stored = store.register(&mara_rev1(&proj)).unwrap();
    assert_eq!(
        stored.tags,
        vec!["lead".to_string(), "recurring".to_string()]
    );

    let from_story = store
        .resolve_for_short(&proj, &short("short-story"), "char-mara", Revision::new(1))
        .unwrap();
    let from_explainer = store
        .resolve_for_short(
            &proj,
            &short("short-explainer"),
            "char-mara",
            Revision::new(1),
        )
        .unwrap();
    assert_eq!(from_story, from_explainer);
    assert_eq!(from_story, stored);
    assert_eq!(from_story.content_hash, hash_of("mara-def-v1"));
    assert_eq!(from_story.source, stored.source);
    assert_eq!(from_story.usage_permissions, stored.usage_permissions);

    let by_tag = store
        .search(&proj, &DirectoryQuery::new().with_tag("Recurring"))
        .unwrap();
    assert_eq!(by_tag.len(), 1);
    assert_eq!(by_tag[0].asset_id, "char-mara");
    assert_eq!(by_tag[0].revision, Revision::new(1));
}

#[test]
fn distinguishes_two_revisions_and_preserves_the_first() {
    let db = temp_db("revisions");
    let store = ProjectDirectoryStore::open(&db).unwrap();
    let proj = project("project-a");
    let rev1 = store.register(&mara_rev1(&proj)).unwrap();

    assert_eq!(
        store.next_revision(&proj, "char-mara").unwrap(),
        Revision::new(2)
    );
    let mut rev2_input = entry(
        &proj,
        "char-mara",
        DirectoryAssetKind::Character,
        store.next_revision(&proj, "char-mara").unwrap().value(),
        "Mara lead",
        "Recurring lead character with a yellow raincoat",
        &["lead", "recurring", "season-two"],
        "mara-def-v2",
    );
    rev2_input.created_at_ms = 1_700_000_100_000;
    let rev2 = store.register(&rev2_input).unwrap();

    let got1 = store
        .get_revision(&proj, "char-mara", Revision::new(1))
        .unwrap();
    let got2 = store
        .get_revision(&proj, "char-mara", Revision::new(2))
        .unwrap();
    let latest = store.get_latest(&proj, "char-mara").unwrap();
    assert_eq!(got1, rev1);
    assert_eq!(got1.content_hash, hash_of("mara-def-v1"));
    assert_eq!(got2, rev2);
    assert_eq!(got2.content_hash, hash_of("mara-def-v2"));
    assert_eq!(latest, rev2);
    assert_eq!(
        store.list_revisions(&proj, "char-mara").unwrap(),
        vec![Revision::new(1), Revision::new(2)]
    );

    let latest_only = store
        .search(&proj, &DirectoryQuery::new().with_text_query("mara"))
        .unwrap();
    assert_eq!(latest_only.len(), 1);
    assert_eq!(latest_only[0].revision, Revision::new(2));

    let mut all_query = DirectoryQuery::new().with_text_query("mara");
    all_query.include_all_revisions = true;
    let all = store.search(&proj, &all_query).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].revision, Revision::new(1));
    assert_eq!(all[1].revision, Revision::new(2));

    let pinned1 = store
        .resolve_for_short(&proj, &short("short-story"), "char-mara", Revision::new(1))
        .unwrap();
    let pinned2 = store
        .resolve_for_short(&proj, &short("short-story"), "char-mara", Revision::new(2))
        .unwrap();
    assert_ne!(pinned1.content_hash, pinned2.content_hash);
    assert_eq!(pinned1, rev1);
    assert_eq!(pinned2, rev2);
}

#[test]
fn search_by_kind_tag_and_text_with_literal_special_characters() {
    let db = temp_db("search");
    let store = ProjectDirectoryStore::open(&db).unwrap();
    let proj = project("project-a");
    store
        .register(&entry(
            &proj,
            "char-mara",
            DirectoryAssetKind::Character,
            1,
            "Mara 100%_lead",
            "Lead with a percent sign in the notes",
            &["recurring", "lead"],
            "search-mara",
        ))
        .unwrap();
    store
        .register(&entry(
            &proj,
            "char-theo",
            DirectoryAssetKind::Character,
            1,
            "Theo plain",
            "Supporting character called Mara once in a note",
            &["supporting"],
            "search-theo",
        ))
        .unwrap();
    store
        .register(&entry(
            &proj,
            "set-workshop",
            DirectoryAssetKind::Environment,
            1,
            "Workshop",
            "Recurring workshop location",
            &["recurring"],
            "search-set",
        ))
        .unwrap();

    // Case-insensitive substring over asset_id, title, and summary.
    let mara = store
        .search(&proj, &DirectoryQuery::new().with_text_query("MARA"))
        .unwrap();
    assert_eq!(mara.len(), 2);

    // The percent and underscore are literal text, never wildcards: only the
    // entry whose title literally contains them may match.
    let special = store
        .search(&proj, &DirectoryQuery::new().with_text_query("100%_"))
        .unwrap();
    assert_eq!(special.len(), 1);
    assert_eq!(special[0].asset_id, "char-mara");
    let percent_only = store
        .search(&proj, &DirectoryQuery::new().with_text_query("%"))
        .unwrap();
    assert_eq!(percent_only.len(), 1);
    assert_eq!(percent_only[0].asset_id, "char-mara");
    let underscore = store
        .search(&proj, &DirectoryQuery::new().with_text_query("_lead"))
        .unwrap();
    assert_eq!(underscore.len(), 1);
    assert_eq!(underscore[0].asset_id, "char-mara");

    // Kind filter.
    let chars = store
        .search(
            &proj,
            &DirectoryQuery::new().with_kind(DirectoryAssetKind::Character),
        )
        .unwrap();
    assert_eq!(chars.len(), 2);

    // Exact tag match after normalization; a prefix is not a match.
    let recurring = store
        .search(&proj, &DirectoryQuery::new().with_tag("RECURRING"))
        .unwrap();
    assert_eq!(recurring.len(), 2);
    let prefix = store
        .search(&proj, &DirectoryQuery::new().with_tag("recur"))
        .unwrap();
    assert!(prefix.is_empty());

    // Combined kind, tag, and text filters.
    let combined = store
        .search(
            &proj,
            &DirectoryQuery::new()
                .with_kind(DirectoryAssetKind::Character)
                .with_tag("recurring")
                .with_text_query("mara"),
        )
        .unwrap();
    assert_eq!(combined.len(), 1);
    assert_eq!(combined[0].asset_id, "char-mara");
}

#[test]
fn cross_project_isolation_never_leaks() {
    let db = temp_db("isolation");
    let store = ProjectDirectoryStore::open(&db).unwrap();
    let proj_a = project("project-a");
    let proj_b = project("project-b");
    store.register(&mara_rev1(&proj_a)).unwrap();
    store
        .register(&entry(
            &proj_b,
            "char-other",
            DirectoryAssetKind::Character,
            1,
            "Other lead",
            "A different project character",
            &["other"],
            "other-def-v1",
        ))
        .unwrap();

    let by_text = store
        .search(&proj_b, &DirectoryQuery::new().with_text_query("mara"))
        .unwrap();
    assert!(by_text.is_empty());
    let by_tag = store
        .search(&proj_b, &DirectoryQuery::new().with_tag("recurring"))
        .unwrap();
    assert!(by_tag.is_empty());
    assert!(matches!(
        store.get_latest(&proj_b, "char-mara"),
        Err(e) if is_not_found(&e)
    ));
    assert!(matches!(
        store.get_revision(&proj_b, "char-mara", Revision::new(1)),
        Err(e) if is_not_found(&e)
    ));
    assert!(store
        .list_revisions(&proj_b, "char-mara")
        .unwrap()
        .is_empty());
    assert!(matches!(
        store.resolve_for_short(
            &proj_b,
            &short("short-in-b"),
            "char-mara",
            Revision::new(1)
        ),
        Err(e) if is_not_found(&e)
    ));

    // Project B sees exactly its own catalog, and project A is unaffected.
    let b_all = store.search(&proj_b, &DirectoryQuery::default()).unwrap();
    assert_eq!(b_all.len(), 1);
    assert_eq!(b_all[0].asset_id, "char-other");
    let a_all = store.search(&proj_a, &DirectoryQuery::default()).unwrap();
    assert_eq!(a_all.len(), 1);
    assert_eq!(a_all[0].asset_id, "char-mara");
}

#[test]
fn conflict_immutability_idempotency_and_sequence_rules() {
    let db = temp_db("conflict");
    let store = ProjectDirectoryStore::open(&db).unwrap();
    let proj = project("project-a");
    let rev1 = store.register(&mara_rev1(&proj)).unwrap();

    // Identical re-registration (tags reordered and recased) is idempotent.
    let again = store.register(&mara_rev1(&proj)).unwrap();
    assert_eq!(again, rev1);

    // Overwriting revision 1 with a different hash conflicts.
    let mut changed_hash = mara_rev1(&proj);
    changed_hash.content_hash = hash_of("mara-def-rewritten");
    assert!(matches!(
        store.register(&changed_hash),
        Err(DirectoryError::Conflict { .. })
    ));

    // Overwriting revision 1 with a different title also conflicts.
    let mut changed_title = mara_rev1(&proj);
    changed_title.title = "Mara someone else".to_string();
    assert!(matches!(
        store.register(&changed_title),
        Err(DirectoryError::Conflict { .. })
    ));

    // Revision 1 on disk is untouched by both failed attempts.
    let still = store
        .get_revision(&proj, "char-mara", Revision::new(1))
        .unwrap();
    assert_eq!(still, rev1);

    // Skipping revision 2 conflicts; revision 0 is invalid input.
    let skipped = entry(
        &proj,
        "char-mara",
        DirectoryAssetKind::Character,
        3,
        "Mara lead",
        "Recurring lead character",
        &["lead", "recurring"],
        "mara-def-v3",
    );
    assert!(matches!(
        store.register(&skipped),
        Err(DirectoryError::Conflict { .. })
    ));
    let mut zero = mara_rev1(&proj);
    zero.revision = Revision::new(0);
    assert!(matches!(
        store.register(&zero),
        Err(DirectoryError::InvalidInput { .. })
    ));
    assert_eq!(
        store.list_revisions(&proj, "char-mara").unwrap(),
        vec![Revision::new(1)]
    );
}

#[test]
fn invalid_asset_ids_are_rejected() {
    let db = temp_db("invalid-ids");
    let store = ProjectDirectoryStore::open(&db).unwrap();
    let proj = project("project-a");
    let bad_ids = [
        "../evil",
        "..",
        ".",
        "a/b",
        "a\\b",
        "a b",
        " leading",
        "trailing ",
        "",
    ];
    for bad in bad_ids {
        let mut item = mara_rev1(&proj);
        item.asset_id = bad.to_string();
        assert!(
            matches!(
                store.register(&item),
                Err(DirectoryError::InvalidInput { .. })
            ),
            "asset_id {bad:?} must be rejected"
        );
    }
    let mut newline_id = mara_rev1(&proj);
    newline_id.asset_id = "bad\nid".to_string();
    assert!(matches!(
        store.register(&newline_id),
        Err(DirectoryError::InvalidInput { .. })
    ));
    // Nothing was catalogued by the rejected attempts.
    assert!(store
        .search(&proj, &DirectoryQuery::default())
        .unwrap()
        .is_empty());
}

#[test]
fn search_limit_is_bounded_and_defaults() {
    let db = temp_db("limit");
    let store = ProjectDirectoryStore::open(&db).unwrap();
    let proj = project("project-a");
    for n in 0..5u64 {
        store
            .register(&entry(
                &proj,
                &format!("prop-item-{n}"),
                DirectoryAssetKind::Prop,
                1,
                "Catalogued prop",
                "prop summary",
                &["prop"],
                &format!("prop-seed-{n}"),
            ))
            .unwrap();
    }
    let limited = store
        .search(&proj, &DirectoryQuery::new().with_limit(2))
        .unwrap();
    assert_eq!(limited.len(), 2);
    assert_eq!(limited[0].asset_id, "prop-item-0");
    assert_eq!(limited[1].asset_id, "prop-item-1");

    // Limit zero selects the default, which returns all five here.
    let defaulted = store.search(&proj, &DirectoryQuery::default()).unwrap();
    assert_eq!(defaulted.len(), 5);
    assert_eq!(DirectoryQuery::default().effective_limit(), 100);
    assert_eq!(
        DirectoryQuery::new().with_limit(5000).effective_limit(),
        1000
    );
    assert_eq!(DirectoryQuery::new().with_limit(7).effective_limit(), 7);
}
