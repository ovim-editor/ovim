//! Diagnostics outlive edits the server has not republished for, and a
//! reopened document starts counting versions afresh.

use crate::helpers;
use helpers::lsp_harness::FakeLsp;
use serde_json::json;

fn publish(lsp: &FakeLsp, message: &str) {
    lsp.script(
        0,
        "auto-diagnostics.json",
        json!({
            "versioned": true,
            "diagnostics": [{
                "range": {"start": {"line": 0, "character": 0},
                          "end": {"line": 0, "character": 3}},
                "severity": 1,
                "message": message,
            }],
        }),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn diagnostics_stay_after_an_edit_the_server_does_not_republish_for() {
    let mut lsp = FakeLsp::start("one\n").await;
    publish(&lsp, "published with the change");
    lsp.test.keys("Ax<Esc>");
    lsp.pump_until("the diagnostic", |lsp| {
        !lsp.test.editor.diagnostics_for_line(0).is_empty()
    })
    .await;

    // The server now stays silent (it publishes on save only).
    std::fs::remove_file(lsp.root(0).join("auto-diagnostics.json")).unwrap();
    lsp.test.keys("Ay<Esc>Az<Esc>");
    lsp.settle().await;
    assert_eq!(lsp.test.buffer_content(), "onexyz\n");
    assert!(
        !lsp.test.editor.diagnostics_for_line(0).is_empty(),
        "the diagnostics vanished although the server never retracted them"
    );
    lsp.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reopened_document_accepts_publications_from_version_one() {
    let mut lsp = FakeLsp::start("one\n").await;
    publish(&lsp, "before closing");
    // Several edits: the document is at a high version when it is closed.
    for edit in ["Aa<Esc>", "Ab<Esc>", "Ac<Esc>", "Ad<Esc>", "Ae<Esc>"] {
        lsp.test.keys(edit);
        lsp.settle().await;
    }
    let uri = lsp.uri(0);
    let manager = lsp.manager();
    lsp.pump_until("the diagnostic", |lsp| {
        lsp.test.editor.diagnostics_for_line(0).len() == 1
    })
    .await;

    // Close the document (another buffer keeps the editor open).
    let other = lsp.root(0).join("other.fk");
    std::fs::write(&other, "other\n").unwrap();
    lsp.test.keys(":w<CR>");
    lsp.test.editor.open_file(&other).unwrap();
    lsp.test.keys(":bprevious<CR>:bdelete!<CR>");
    lsp.wait_for_event(0, "textDocument/didClose").await;
    publish(&lsp, "after reopening");
    lsp.test.keys(&format!(":e {}<CR>", lsp.file(0).display()));
    lsp.pump_until("the second didOpen", |lsp| {
        lsp.events(0, "textDocument/didOpen").len() >= 2
    })
    .await;
    lsp.settle().await;

    let messages: Vec<String> = manager
        .get_diagnostics(&uri)
        .await
        .into_iter()
        .map(|d| d.message)
        .collect();
    assert_eq!(messages, vec!["after reopening".to_string()]);
    lsp.stop().await;
}

/// A server can suppress consecutive empty publications. Keep typing after
/// fixing a syntax error, so the only retraction races with the next edit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_single_clear_survives_typing_and_saving() {
    let mut lsp = FakeLsp::start("for (let i = 0; i < 3; i++) {}\n").await;
    let manager = lsp.manager();
    let uri = lsp.uri(0);
    publish(&lsp, "',' expected");
    lsp.test.keys("f;r ");
    lsp.pump_until("the syntax error", |lsp| {
        !lsp.test.editor.diagnostics_for_line(0).is_empty()
    })
    .await;
    std::fs::remove_file(lsp.root(0).join("auto-diagnostics.json")).unwrap();

    lsp.test.keys("r;");
    lsp.test.editor.ensure_lsp_document_synced().await;
    lsp.test.keys("A <Esc>");
    lsp.test.editor.send_lsp_changes_if_modified().await;
    assert!(manager.get_document_version(&uri).await > manager.get_last_sent_version(&uri).await);

    manager
        .set_diagnostics(uri.clone(), "fakels", vec![], None)
        .await;
    lsp.test.keys("A <Esc>:w<CR>");
    lsp.wait_for_event(0, "textDocument/didSave").await;
    lsp.pump_until("the only clear to reach the display", |lsp| {
        lsp.test.editor.diagnostics_for_line(0).is_empty()
    })
    .await;
    assert!(manager.get_diagnostics(&uri).await.is_empty());
    assert_eq!(lsp.test.editor.get_diagnostic_count().await.0, 0);
    assert!(lsp.violations(0).is_empty());
    lsp.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edit_between_clear_and_redraw_does_not_keep_old_errors() {
    let mut lsp = FakeLsp::start("one\n").await;
    publish(&lsp, "obsolete");
    lsp.test.keys("Ax<Esc>");
    lsp.pump_until("the error before the edit", |lsp| {
        !lsp.test.editor.diagnostics_for_line(0).is_empty()
    })
    .await;
    std::fs::remove_file(lsp.root(0).join("auto-diagnostics.json")).unwrap();

    let manager = lsp.manager();
    let uri = lsp.uri(0);
    let version = manager.get_last_sent_version(&uri).await;
    manager
        .set_diagnostics(uri, "fakels", vec![], Some(version))
        .await;
    // The manager has accepted the clear, but the UI hasn't fetched it yet.
    lsp.test.keys("Ay<Esc>");
    lsp.test.editor.ensure_lsp_document_synced().await;
    lsp.settle().await;
    assert!(lsp.test.editor.diagnostics_for_line(0).is_empty());
    assert_eq!(lsp.test.editor.get_diagnostic_count().await.0, 0);
    lsp.stop().await;
}
