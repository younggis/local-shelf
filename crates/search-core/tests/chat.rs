//! Chat export import and message search.

use std::path::Path;

use search_core::chat;
use search_core::db::Database;
use search_core::platform::CancelFlag;

fn write_qq_export(dir: &Path) {
    let folder = dir.join("qq").join("123456");
    std::fs::create_dir_all(&folder).expect("qq folder");
    let body = "\u{4fe1}\u{606f}\u{8bb0}\u{5f55}\n\
2024-01-02 13:04:05 \u{5f20}\u{4e09}(123456)\n\
\u{62a5}\u{4ef7}\u{5355}\u{5df2}\u{53d1}\u{ff0c}\u{8bf7}\u{67e5}\u{6536}\u{3002}\n\
\n\
2024-01-02 13:05:10 \u{674e}\u{56db}(654321)\n\
\u{6536}\u{5230}\u{ff0c}\u{542b}\u{7a0e}\u{603b}\u{4ef7}\u{662f} 12,000 \u{5143}\u{3002}\n";
    std::fs::write(folder.join("chat.txt"), body).expect("qq txt");
}

fn write_wechat_db(dir: &Path) {
    let folder = dir.join("wechat").join("wxid_demo");
    std::fs::create_dir_all(&folder).expect("wechat folder");
    let path = folder.join("MSG.db");
    let connection = rusqlite::Connection::open(&path).expect("sqlite");
    connection
        .execute_batch(
            "CREATE TABLE MSG (
                 localId INTEGER PRIMARY KEY,
                 StrTalker TEXT NOT NULL,
                 CreateTime INTEGER NOT NULL,
                 StrContent TEXT NOT NULL,
                 Type INTEGER NOT NULL
             );
             INSERT INTO MSG(StrTalker, CreateTime, StrContent, Type)
             VALUES ('wxid_friend', 1700000000, '\u{4f1a}\u{8bae}\u{7eaa}\u{8981}\u{5df2}\u{6574}\u{7406}\u{ff0c}\u{4fdd}\u{5b58}\u{5728}\u{5171}\u{4eab}\u{76ee}\u{5f55}\u{3002}', 1);
             INSERT INTO MSG(StrTalker, CreateTime, StrContent, Type)
             VALUES ('wxid_friend', 1700000100, '\u{56fe}\u{7247}', 3);",
        )
        .expect("schema");
    connection.close().expect("close");
}

#[test]
fn imports_text_and_decrypted_databases_then_searches() {
    let dir = tempfile::tempdir().expect("tempdir");
    let exports = dir.path().join("exports");
    std::fs::create_dir_all(&exports).expect("exports");
    write_qq_export(&exports);
    write_wechat_db(&exports);

    let db = Database::open(dir.path().join("index.db")).expect("db");
    let cancel = CancelFlag::new();
    let report = chat::import_dir(&db, &exports, &cancel).expect("import");
    assert_eq!(report.files_seen, 2, "report: {report:?}");
    assert_eq!(report.files_imported, 2, "report: {report:?}");
    assert_eq!(report.failed, 0, "report: {report:?}");
    assert!(report.messages >= 4, "report: {report:?}");

    let conn = db.writer().expect("writer");
    let sources = chat::list_sources(&conn).expect("sources");
    assert_eq!(sources.len(), 2);
    assert!(sources.iter().any(|source| source.platform == "qq"));
    assert!(sources.iter().any(|source| source.platform == "wechat"));

    let page = chat::search(
        &conn,
        &chat::ChatSearchRequest {
            q: "\u{62a5}\u{4ef7}\u{5355}".to_string(),
            conversation: None,
            source_id: None,
            limit: None,
            offset: None,
        },
    )
    .expect("search");

    assert_eq!(page.total_hits, 1, "hits: {page:?}");
    assert!(page.hits[0].snippet.contains("\u{62a5}\u{4ef7}\u{5355}"));

    let page = chat::search(
        &conn,
        &chat::ChatSearchRequest {
            q: "\u{4f1a}\u{8bae}\u{7eaa}\u{8981}".to_string(),
            conversation: Some("wxid_friend".to_string()),
            source_id: None,
            limit: None,
            offset: None,
        },
    )
    .expect("search conversation");
    assert_eq!(page.total_hits, 1);
    assert_eq!(page.hits[0].platform, "wechat");

    // Re-import without changes must skip both files.
    drop(conn);
    let report = chat::import_dir(&db, &exports, &cancel).expect("re-import");
    assert_eq!(report.files_imported, 0, "report: {report:?}");
    assert_eq!(report.files_skipped, 2, "report: {report:?}");
}

#[test]
fn jsonl_round_trip_and_source_removal() {
    let dir = tempfile::tempdir().expect("tempdir");
    let exports = dir.path().join("exports");
    let folder = exports.join("wecom").join("user");
    std::fs::create_dir_all(&folder).expect("folder");
    let line = serde_json::json!({
        "conversationId": "conv-1",
        "conversationName": "\u{9879}\u{76ee}\u{7fa4}",
        "senderName": "\u{738b}\u{4e94}",
        "sentAt": 1700000200,
        "kind": "text",
        "text": "\u{4ea4}\u{4ed8}\u{5468}\u{671f}\u{786e}\u{8ba4}\u{4e3a}\u{4e24}\u{5468}\u{3002}",
        "msgUid": "m-1"
    });
    std::fs::write(folder.join("chat.jsonl"), line.to_string()).expect("jsonl");

    let db = Database::open(dir.path().join("index.db")).expect("db");
    let cancel = CancelFlag::new();
    let report = chat::import_dir(&db, &exports, &cancel).expect("import");
    assert_eq!(report.messages, 1, "report: {report:?}");

    let conn = db.writer().expect("writer");
    let page = chat::search(
        &conn,
        &chat::ChatSearchRequest {
            q: "\u{4ea4}\u{4ed8}\u{5468}\u{671f}".to_string(),
            conversation: None,
            source_id: None,
            limit: None,
            offset: None,
        },
    )
    .expect("search");
    assert_eq!(page.total_hits, 1);

    let source_id = page.hits[0].source_id;
    chat::remove_source(&conn, source_id).expect("remove");
    let page = chat::search(
        &conn,
        &chat::ChatSearchRequest {
            q: "\u{4ea4}\u{4ed8}\u{5468}\u{671f}".to_string(),
            conversation: None,
            source_id: None,
            limit: None,
            offset: None,
        },
    )
    .expect("search after remove");
    assert_eq!(page.total_hits, 0);
    assert!(chat::list_sources(&conn).expect("sources").is_empty());
}
