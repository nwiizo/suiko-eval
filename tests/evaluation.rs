use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::tempdir;

fn eval_command() -> Command {
    Command::cargo_bin("suiko-eval").expect("suiko-eval binary")
}

#[test]
fn fetch_downloads_html_and_records_a_compatible_lock_entry() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local HTTP server");
    let address = listener.local_addr().expect("local HTTP address");
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept HTTP request");
        let mut request = [0_u8; 4096];
        let _ = stream.read(&mut request).expect("read HTTP request");
        let body = concat!(
            "<html><article>",
            "<h2>概要</h2>",
            "<p>第一段落です。</p>",
            "<p>第二段落&amp;詳細。</p>",
            "</article></html>",
        );
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .expect("write HTTP response");
    });

    let dir = tempdir().expect("temporary directory");
    let eval_dir = dir.path().join("eval");
    fs::create_dir_all(&eval_dir).expect("create eval directory");
    let sources_path = eval_dir.join("sources.toml");
    fs::write(
        &sources_path,
        format!(
            r#"version = 1

[[source]]
id = "local-html"
type = "web"
url = "http://{address}/article"
title = "テスト記事"
author = "テスト著者"
genre = "essay"
split = "dev"
"#,
        ),
    )
    .expect("write sources manifest");

    eval_command()
        .args([
            "fetch",
            sources_path.to_str().expect("UTF-8 path"),
            "--id",
            "local-html",
        ])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "summary: 1 succeeded, 0 failed (total 1)",
        ));
    server.join().expect("join local HTTP server");

    let body = "## 概要\n\n第一段落です。\n\n第二段落&詳細。";
    let expected = format!(
        "---\nid: local-html\nsource_url: http://{address}/article\ntitle: \"テスト記事\"\nauthor: \"テスト著者\"\ngenre: essay\nextract_method: generic\nchars: 24\n---\n\n{body}\n"
    );
    let fetched_path = eval_dir.join("corpus/external/local-html.md");
    assert_eq!(
        fs::read_to_string(&fetched_path).expect("read fetched document"),
        expected
    );

    let lock: serde_json::Value = serde_json::from_slice(
        &fs::read(eval_dir.join("corpus/external-lock.json")).expect("read lock file"),
    )
    .expect("valid lock JSON");
    let entry = &lock["entries"]["local-html"];
    assert_eq!(lock["version"], 1);
    assert_eq!(entry["url"], format!("http://{address}/article"));
    assert_eq!(entry["chars"], 24);
    assert_eq!(entry["extract_method"], "generic");
    assert!(
        entry["sha256"]
            .as_str()
            .is_some_and(|value| value.len() == 64)
    );
    assert!(
        entry["fetched_at"]
            .as_str()
            .is_some_and(|value| value.ends_with('Z') && value.len() == 20)
    );
}

#[test]
fn fetch_follows_redirects_decodes_shift_jis_and_records_http_errors() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (encoded, _, errors) =
        encoding_rs::SHIFT_JIS.encode("<article><p>日本語の本文です。</p></article>");
    assert!(!errors);
    let encoded = encoded.into_owned();
    let server = thread::spawn(move || {
        for (path, status, headers, body) in [
            ("/redirect", "302 Found", "Location: /body\r\n", Vec::new()),
            (
                "/body",
                "200 OK",
                "Content-Type: text/html; charset=Shift_JIS\r\n",
                encoded,
            ),
            (
                "/unavailable",
                "503 Service Unavailable",
                "Content-Type: text/html\r\n",
                b"<article>unavailable</article>".to_vec(),
            ),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut request = [0_u8; 4096];
            let len = stream.read(&mut request).unwrap();
            assert!(
                String::from_utf8_lossy(&request[..len])
                    .starts_with(&format!("GET {path} HTTP/1.1"))
            );
            write!(
                stream,
                "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
        }
    });
    let dir = tempdir().unwrap();
    let sources = dir.path().join("sources.toml");
    fs::write(
        &sources,
        format!(
            r#"version = 1
[[source]]
id = "redirected"
type = "web"
url = "http://{address}/redirect"
title = "文字コードの確認"
author = "テスト著者"
genre = "tech"
split = "dev"
[[source]]
id = "unavailable"
type = "web"
url = "http://{address}/unavailable"
title = "取得失敗"
author = "テスト著者"
genre = "tech"
split = "dev"
"#
        ),
    )
    .unwrap();
    eval_command()
        .args(["fetch", sources.to_str().unwrap()])
        .assert()
        .failure()
        .stderr(predicate::str::contains("1 succeeded, 1 failed"));
    server.join().unwrap();
    let body = fs::read_to_string(dir.path().join("corpus/external/redirected.md")).unwrap();
    assert!(body.contains("日本語の本文です。"));
    assert!(!dir.path().join("corpus/external/unavailable.md").exists());
    let lock: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join("corpus/external-lock.json")).unwrap())
            .unwrap();
    assert!(lock["entries"]["redirected"]["sha256"].is_string());
    assert!(
        lock["entries"]["unavailable"]["error"]
            .as_str()
            .unwrap()
            .contains("503")
    );
}

#[test]
fn fetch_preserves_completed_entries_when_a_later_document_cannot_be_written() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local HTTP server");
    let address = listener.local_addr().expect("local HTTP address");
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept HTTP request");
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).expect("read HTTP request");
            let body = "<html><article><p>取得本文です。</p></article></html>";
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .expect("write HTTP response");
        }
    });

    let dir = tempdir().expect("temporary directory");
    let eval_dir = dir.path().join("eval");
    let external_dir = eval_dir.join("corpus/external");
    fs::create_dir_all(external_dir.join("write-fails.md"))
        .expect("create directory at second output path");
    let sources_path = eval_dir.join("sources.toml");
    fs::write(
        &sources_path,
        format!(
            r#"version = 1

[[source]]
id = "write-succeeds"
type = "web"
url = "http://{address}/first"
title = "成功"
author = "著者"
genre = "essay"

[[source]]
id = "write-fails"
type = "web"
url = "http://{address}/second"
title = "失敗"
author = "著者"
genre = "essay"
"#,
        ),
    )
    .expect("write sources manifest");

    eval_command()
        .args(["fetch", sources_path.to_str().expect("UTF-8 path")])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("summary: 1 succeeded, 1 failed (total 2)").count(1));
    server.join().expect("join local HTTP server");

    let lock: serde_json::Value = serde_json::from_slice(
        &fs::read(eval_dir.join("corpus/external-lock.json")).expect("read lock file"),
    )
    .expect("valid lock JSON");
    assert!(lock["entries"]["write-succeeds"]["sha256"].is_string());
    assert!(lock["entries"]["write-fails"]["error"].is_string());
}

#[test]
fn fetch_reports_output_directory_creation_as_a_write_error() {
    let dir = tempdir().expect("temporary directory");
    let eval_dir = dir.path().join("eval");
    fs::create_dir_all(&eval_dir).expect("create eval directory");
    fs::write(eval_dir.join("corpus"), "not a directory").expect("create path blocker");
    let sources_path = eval_dir.join("sources.toml");
    fs::write(&sources_path, "version = 1\n").expect("write sources manifest");

    eval_command()
        .args(["fetch", sources_path.to_str().expect("UTF-8 path")])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("評価データを書き込めません"));
}

#[test]
fn report_summarizes_human_and_ai_documents_by_category() {
    eval_command()
        .args(["report", "eval/corpus.toml"])
        .assert()
        .success()
        .stdout(predicate::str::contains("documents: human=14 ai=4"))
        .stdout(predicate::str::contains("fpr=0.000"))
        .stdout(predicate::str::contains("genre=essay human=14 ai=2"))
        .stdout(predicate::str::contains(
            "nominal_ending\thuman=0/14 fpr=0.000 ci95=0.000-0.215 findings=0\tai=1/4 detection=0.250 ci95=0.046-0.699 low_n findings=1",
        ))
        // ai-tech-001の具体的な提案「始めてみてはいかがでしょうか」を除き、「本記事では」2件を含む。
        .stdout(predicate::str::contains(
            "forbidden_phrase\thuman=6/14 fpr=0.429 ci95=0.214-0.674 findings=14\tai=3/4 detection=0.750 ci95=0.301-0.954 low_n findings=20",
        ))
        .stdout(predicate::str::contains(
            "lane=reading_load category=sentence_too_long\thuman=13/14 prevalence=0.929",
        ));
}

#[test]
fn sweep_compares_selected_thresholds_without_changing_the_manifest() {
    eval_command()
        .args([
            "sweep",
            "eval/corpus.toml",
            "--rule",
            "repeated-sentence-lead",
            "--values",
            "3,7",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("rule: repeated_sentence_lead"))
        .stdout(predicate::str::contains(
            "split=devのみで探索する。holdoutは閾値選定に使わない",
        ))
        .stdout(predicate::str::contains("value=3"))
        .stdout(predicate::str::contains("value=7"));
}

#[test]
fn sweep_reports_reading_load_rules_as_prevalence() {
    eval_command()
        .args([
            "sweep",
            "eval/corpus.toml",
            "--rule",
            "sentence-too-long",
            "--values",
            "110",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("rule: sentence_too_long"))
        .stdout(predicate::str::contains(
            "value=110 human=10/11 prevalence=0.909",
        ));
}

#[test]
fn labeled_reports_detection_and_fpr_per_category() {
    eval_command()
        .args(["labeled", "eval/corpus.toml"])
        .assert()
        .success()
        // 2026-11-15: 規則の族（suiko docs/rule-families.md）で新設・拡張した8規則の標本85件を足した。
        // 2026-12-05: yomiyasu・natural-japaneseから取り込んだ評価中の7規則の標本108件を足した。
        .stdout(predicate::str::contains("samples: total=621 categories=51"))
        .stdout(predicate::str::contains(
            "category=dash_list_ending\tfire=5/5 detection=1.000 ci95=0.566-1.000\tsilent_fired=0/11",
        ))
        .stdout(predicate::str::contains(
            "category=stock_expression\tfire=5/5 detection=1.000 ci95=0.566-1.000\tsilent_fired=0/10",
        ))
        .stdout(predicate::str::contains("ci=wilson95 low_n<5"))
        .stdout(predicate::str::contains("corpus: sha256="))
        .stdout(predicate::str::contains(
            "category=nominal_ending\tfire=1/1 detection=1.000 ci95=0.207-1.000 low_n\tsilent_fired=0/1 fpr=0.000 ci95=0.000-0.793 low_n",
        ))
        .stdout(predicate::str::contains(
            "category=low_lexical_diversity_ttr\tfire=1/1 detection=1.000 ci95=0.207-1.000 low_n\tsilent_fired=1/2 fpr=0.500 ci95=0.095-0.905 low_n",
        ))
        .stdout(predicate::str::contains(
            "category=abstract_metaphor\tfire=14/14 detection=1.000 ci95=0.785-1.000\tsilent_fired=1/22 fpr=0.045 ci95=0.008-0.218",
        ))
        .stdout(predicate::str::contains(
            "category=technical_jargon_metaphor\tfire=16/16 detection=1.000 ci95=0.806-1.000\tsilent_fired=0/19 fpr=0.000 ci95=0.000-0.168",
        ))
        .stdout(predicate::str::contains(
            "category=vague_sensory_term\tfire=10/10 detection=1.000 ci95=0.722-1.000\tsilent_fired=0/15 fpr=0.000 ci95=0.000-0.204",
        ))
        .stdout(predicate::str::contains(
            "category=repeated_sentence_ending\tfire=5/5 detection=1.000 ci95=0.566-1.000\tsilent_fired=0/6",
        ))
        .stdout(predicate::str::contains(
            "category=negated_contrast\tfire=5/5 detection=1.000 ci95=0.566-1.000\tsilent_fired=0/6",
        ))
        .stdout(predicate::str::contains(
            "category=short_topic_comma\tfire=5/5 detection=1.000 ci95=0.566-1.000\tsilent_fired=0/7",
        ))
        .stdout(predicate::str::contains(
            "category=short_subject_comma\tfire=5/5 detection=1.000 ci95=0.566-1.000\tsilent_fired=0/6",
        ))
        .stdout(predicate::str::contains(
            "category=short_object_comma\tfire=10/10 detection=1.000 ci95=0.722-1.000\tsilent_fired=0/15",
        ))
        .stdout(predicate::str::contains(
            "category=copy_fragment\tfire=5/5 detection=1.000 ci95=0.566-1.000\tsilent_fired=0/10 fpr=0.000 ci95=0.000-0.278",
        ))
        .stdout(predicate::str::contains(
            "category=buried_list\tfire=5/5 detection=1.000 ci95=0.566-1.000\tsilent_fired=0/10 fpr=0.000 ci95=0.000-0.278",
        ))
        .stdout(predicate::str::contains(
            "category=buried_question_list\tfire=10/10 detection=1.000 ci95=0.722-1.000\tsilent_fired=0/12 fpr=0.000 ci95=0.000-0.243",
        ))
        .stdout(predicate::str::contains(
            "category=declared_item_count_mismatch\tfire=10/10 detection=1.000 ci95=0.722-1.000\tsilent_fired=0/10 fpr=0.000 ci95=0.000-0.278",
        ))
        // 2026-11-04の評価専用標本で外れた13件のうち、2026-11-06に4規則を直した後も残る2件
        // （calibration.md）と、既知のTTRの1件。
        .stdout(predicate::str::contains(
            "category=explanatory_metaphor\tfire=5/5 detection=1.000",
        ))
        .stdout(predicate::str::contains(
            "category=calque_phrase\tfire=6/6 detection=1.000 ci95=0.610-1.000\tsilent_fired=0/6",
        ))
        // 2026-11-15の標本で外れた1件（航海の語のない実物の羅針盤を述語にした文）を加える。
        // 2026-12-05の標本で外れた3件（形容詞の連用形の並び、倒置、区間のダッシュ）を加える。
        .stdout(predicate::str::contains("mismatches: 7"))
        .stdout(predicate::str::contains("mismatch id=thin-evaluation-fire-004"))
        .stdout(predicate::str::contains("mismatch id=compressed-relation-fire-001"))
        .stdout(predicate::str::contains("mismatch id=low-ttr-silent-002"))
        .stdout(predicate::str::contains("mismatch id=abstract-metaphor-silent-104"))
        .stdout(predicate::str::contains("mismatch id=bare-verb-chain-silent-005"))
        .stdout(predicate::str::contains("mismatch id=copy-comma-noun-silent-009"))
        .stdout(predicate::str::contains("mismatch id=dash-insertion-silent-009"));
}

#[test]
fn length_analysis_reports_document_buckets_separately() {
    eval_command()
        .args(["length-analysis", "eval/corpus.toml"])
        .assert()
        .success()
        .stdout(predicate::str::contains("bucket=<1000"))
        .stdout(predicate::str::contains("bucket=1000-3999"))
        .stdout(predicate::str::contains("bucket=>=4000"))
        .stdout(predicate::str::contains(
            "bucket=>=4000 category=repeated_sentence_lead human=0/11 fpr=0.000",
        ))
        .stdout(predicate::str::contains(
            "bucket=>=4000 lane=reading_load category=sentence_too_long",
        ));
}

// calibrate契約: 制約(人間fprのWilson上限)をfeasible判定に使い、dev splitのみで
// 探索する。分母が5未満の側があれば事前条件未達を明示する。
#[test]
fn calibrate_marks_feasibility_against_the_wilson_upper_bound() {
    eval_command()
        .args([
            "calibrate",
            "eval/corpus.toml",
            "--rule",
            "low-specificity",
            "--values=-0.15,-0.10",
            "--max-human-fpr-upper",
            "0.10",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "constraint: human fpr wilson95 upper <= 0.100",
        ))
        .stdout(predicate::str::contains("feasible="))
        .stdout(predicate::str::contains("事前条件未達"))
        .stdout(predicate::str::contains("recommendation:"));
}

// vocab契約: 語句ごとの人間/AI出現(文書数と10万字あたり率)と対数頻度比を出し、
// 追加候補は判断材料として提示するだけで自動採用しない。
#[test]
fn vocab_reports_per_phrase_rates_and_candidates() {
    eval_command()
        .args([
            "vocab",
            "eval/corpus.toml",
            "--exclude-id-prefix",
            "aozora-",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("excluded: id prefix \"aozora-\""))
        .stdout(predicate::str::contains("list=forbidden_phrase phrase="))
        .stdout(predicate::str::contains("list=hype_expression phrase="))
        .stdout(predicate::str::contains("log2_ratio="))
        .stdout(predicate::str::contains("candidates:"));
}

// report --split holdout: holdoutの一度きり評価の経路。dev文書は含まれない。
#[test]
fn report_can_evaluate_the_holdout_split_alone() {
    eval_command()
        .args(["report", "eval/corpus.toml", "--split", "holdout"])
        .assert()
        .success()
        .stdout(predicate::str::contains("documents: human=3 ai=0"))
        .stdout(predicate::str::contains(
            "split=holdoutのみを評価対象にしている",
        ));
}

#[test]
fn manifest_rejects_content_that_does_not_match_its_hash() {
    let dir = tempdir().expect("temporary directory");
    fs::write(dir.path().join("document.md"), "実測した文書です。\n").expect("write document");
    fs::write(
        dir.path().join("corpus.toml"),
        r#"version = 1

[[document]]
id = "human-001"
path = "document.md"
label = "human"
genre = "essay"
source = "local fixture"
license = "MIT"
sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
"#,
    )
    .expect("write manifest");

    eval_command()
        .args([
            "report",
            dir.path().join("corpus.toml").to_str().expect("UTF-8 path"),
        ])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("SHA-256"));
}

#[test]
fn manifest_rejects_a_sample_with_an_unknown_category() {
    let dir = tempdir().expect("temporary directory");
    fs::write(dir.path().join("document.md"), "実測した文書です。\n").expect("write document");
    fs::write(dir.path().join("sample.md"), "検証用の本文です。\n").expect("write sample");
    fs::write(
        dir.path().join("corpus.toml"),
        r#"version = 1

[[document]]
id = "human-001"
path = "document.md"
label = "human"
genre = "essay"
source = "local fixture"
license = "MIT"
sha256 = "73366d99dc2eff0d36a13b2f8bb3a403541298c3e0908a163676274fabbf6e3d"

[[sample]]
id = "sample-001"
path = "sample.md"
category = "no_such_rule"
expect = "fire"
"#,
    )
    .expect("write manifest");

    eval_command()
        .args([
            "labeled",
            dir.path().join("corpus.toml").to_str().expect("UTF-8 path"),
        ])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("未知のルール"));
}
#[test]
fn feedback_keeps_unreviewed_and_deferred_findings_out_of_acceptance_rate() {
    use assert_cmd::cargo::cargo_bin_cmd;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("decisions.json");
    let decisions = serde_json::json!({"schema_version": 1, "decisions": [
        {"id": "a", "file": "draft.md", "source_sha256": "a".repeat(64), "category": "short_topic_comma", "line": 1, "decision": "accepted", "reason": "読点が不要"},
        {"id": "b", "file": "draft.md", "source_sha256": "a".repeat(64), "category": "short_topic_comma", "line": 2, "decision": "retained", "reason": "長い主語の区切り"},
        {"id": "c", "file": "draft.md", "source_sha256": "a".repeat(64), "category": "short_topic_comma", "line": 3, "decision": "deferred", "reason": "著者に確認"},
        {"id": "d", "file": "draft.md", "source_sha256": "a".repeat(64), "category": "short_topic_comma", "line": 4, "decision": "unreviewed", "reason": ""}
    ]});
    std::fs::write(&file, serde_json::to_vec(&decisions).unwrap()).unwrap();
    let output = cargo_bin_cmd!("suiko-eval")
        .arg("feedback")
        .arg(&file)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["categories"][0]["total"], 4);
    assert_eq!(report["categories"][0]["reviewed"], 2);
    assert_eq!(report["categories"][0]["acceptance_rate"], 0.5);
    assert_eq!(report["categories"][0]["reviewed_fraction"], 0.5);
    let mut invalid = decisions;
    invalid["decisions"][1]["id"] = serde_json::json!("a");
    std::fs::write(&file, serde_json::to_vec(&invalid).unwrap()).unwrap();
    cargo_bin_cmd!("suiko-eval")
        .arg("feedback")
        .arg(&file)
        .assert()
        .failure();
}

#[test]
fn quality_gates_each_rule_by_human_noise_and_fixtures() {
    eval_command()
        .args(["quality", "eval/corpus.toml"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "category\ttier\thuman_fire\thuman_upper\tfixtures_fire\tfixtures_silent\tnoise\tfixtures\taction",
        ))
        // 人間14文書の6文書に付く既定規則は、正例が揃っていても降格候補になる。
        .stdout(predicate::str::contains(
            "forbidden_phrase\tdefault\t6/14\t0.674\t0/0\t0/0\tnoisy\tinsufficient\tdemotion_candidate",
        ))
        // 表記の検査は人間文書に付いても雑音として数えない。
        .stdout(predicate::str::is_match("auxiliary_kana\tdefault\t12/14\t[0-9.]+\t0/0\t0/0\tnotation\tinsufficient\tadd_fixtures").unwrap())
        .stdout(predicate::str::contains("summary demotion_candidate="));
    eval_command()
        .args([
            "quality",
            "eval/corpus.toml",
            "--max-human-fire-upper",
            "1.5",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("max-human-fire-upper"));
}

// 2026-11-06の生成文書と注釈（slop-2026-11-06/README.md）。読点の規則（v0.4.3から主語の読点を加えた3規則）を外した検出と、
// 当たった規則を明細に出すことを固定する。規則を変えたら値を測り直してREADMEも更新する。
#[test]
fn spans_reports_detection_with_and_without_incidental_rules() {
    eval_command()
        .args(["spans", "eval/slop-2026-11-06/annotations.toml"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "mode=default spans=50 accepted=0 unreviewed=50",
        ))
        // v0.4.3の主語の読点（short_subject_comma）が「祭りの夢が、」で偶然重なり、8件から9件になった。
        .stdout(predicate::str::contains("overall\tdetected=9/50"))
        .stdout(predicate::str::contains(
            "hit\tsonnet-10-business-motto\tover_compression\t主題と述語の不一致\tshort_topic_comma\t雑談は、仕事だ",
        ));
    eval_command()
        .args([
            "spans",
            "eval/slop-2026-11-06/annotations.toml",
            "--experimental",
            "--ignore",
            "short_topic_comma,short_object_comma,short_subject_comma",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "ignored_categories=short_topic_comma,short_object_comma,short_subject_comma",
        ))
        .stdout(predicate::str::contains("overall\tdetected=12/50"))
        .stdout(predicate::str::contains(
            "category=elaborate_simile\t105\t6\t6",
        ));
    // 第3回（25〜36）は規則の調整に使っていない評価用。idの正規表現で分けて測る。
    eval_command()
        .args([
            "spans",
            "eval/slop-2026-11-06/annotations.toml",
            "--documents=-(2[5-9]|3[0-6])-",
            "--ignore",
            "short_topic_comma,short_object_comma,short_subject_comma",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("documents=60 "))
        .stdout(predicate::str::contains(
            "documents_filter=-(2[5-9]|3[0-6])-",
        ))
        .stdout(predicate::str::contains("overall\tdetected=0/7"));
}

// natural-japanese・yomiyasuのlintの出力を保存したキャッシュだけで照合する（スクリプトは実行しない）。
// 値は eval/competitive-review-2026-11-15.md と合わせる。
#[test]
fn spans_measure_other_linters_from_cached_outputs() {
    let incidental =
        "--ignore=short_topic_comma,short_object_comma,short_subject_comma,pause_comma";
    for (linter, cache, experimental, detected) in [
        (
            "natural-japanese",
            "eval/slop-2026-11-06/linters/natural-japanese-840bd40",
            false,
            "overall\tdetected=0/50",
        ),
        (
            "natural-japanese",
            "eval/slop-2026-11-06/linters/natural-japanese-840bd40-experimental",
            true,
            "overall\tdetected=4/50",
        ),
        (
            "yomiyasu",
            "eval/slop-2026-11-06/linters/yomiyasu-3.0.0",
            false,
            "overall\tdetected=3/50",
        ),
    ] {
        let mut command = eval_command();
        command.args([
            "spans",
            "eval/slop-2026-11-06/annotations.toml",
            incidental,
            "--reading-load",
            "--linter",
            linter,
            "--linter-cache",
            cache,
        ]);
        if experimental {
            command.arg("--experimental");
        }
        command
            .assert()
            .success()
            .stdout(predicate::str::contains(format!("linter={linter} ")))
            .stdout(predicate::str::contains("reading_load=on"))
            .stdout(predicate::str::contains(detected));
    }
    // suikoも読解負荷を足して比べられる。読解負荷の指摘は注釈と重ならない。
    eval_command()
        .args([
            "spans",
            "eval/slop-2026-11-06/annotations.toml",
            incidental,
            "--reading-load",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("overall\tdetected=4/50"));
    // 列を返さないツールと同じ粒度にするため、行単位でも照合できる。
    eval_command()
        .args([
            "spans",
            "eval/slop-2026-11-06/annotations.toml",
            incidental,
            "--lines",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("granularity=line"))
        // v0.4.3の文末の連続・否定対比が、1行1段落の同じ行に付いて10件から11件になった（行単位の甘い照合）。
        .stdout(predicate::str::contains("overall\tdetected=11/50"));
}

#[test]
fn spans_reject_inconsistent_linter_options() {
    eval_command()
        .args([
            "spans",
            "eval/slop-2026-11-06/annotations.toml",
            "--linter",
            "yomiyasu",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--linter-cache"));
    eval_command()
        .args([
            "spans",
            "eval/slop-2026-11-06/annotations.toml",
            "--experimental",
            "--linter",
            "yomiyasu",
            "--linter-cache",
            "eval/slop-2026-11-06/linters/yomiyasu-3.0.0",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--experimental"));
    // 実験的な規則なしで取った出力を、--experimentalの照合に使わない。
    eval_command()
        .args([
            "spans",
            "eval/slop-2026-11-06/annotations.toml",
            "--experimental",
            "--linter",
            "natural-japanese",
            "--linter-cache",
            "eval/slop-2026-11-06/linters/natural-japanese-840bd40",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("experimental=false"));
    // キャッシュにない文書は、スクリプトがなければ実行せずに止まる。
    let empty = tempdir().expect("temporary directory");
    eval_command()
        .args([
            "spans",
            "eval/slop-2026-11-06/annotations.toml",
            "--linter",
            "yomiyasu",
            "--linter-cache",
        ])
        .arg(empty.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("--linter-script"));
}

// 他のツールの指摘のうち、suikoの指摘と同じ箇所に当たるものを規則ごとに数える。
#[test]
fn coverage_counts_other_linter_findings_that_suiko_also_points_to() {
    eval_command()
        .args([
            "coverage",
            "eval/slop-2026-11-06/annotations.toml",
            "--linter",
            "yomiyasu",
            "--linter-cache",
            "eval/slop-2026-11-06/linters/yomiyasu-3.0.0",
            "--show",
            "metaphor_verb,calque",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("documents=180 chars=123698"))
        // v0.4.3（2026-11-15）の文末の連続・「土台」「羅針盤」・「効く」で、同じ箇所を指す数が変わった。
        .stdout(predicate::str::contains(
            "category=sentence_end_repetition\t17\t37\t37\t0\t37\t37\trepeated_sentence_ending:37",
        ))
        .stdout(predicate::str::contains(
            "category=slop_vocabulary\t13\t13\t13\t0\t8\t8\tabstract_metaphor:8",
        ))
        .stdout(predicate::str::contains(
            "category=metaphor_verb\t2\t2\t2\t2\t2\t2\ttechnical_jargon_metaphor:2",
        ))
        // 小説・随筆の実物の「玄関」は指さない。
        .stdout(predicate::str::contains(
            "uncovered\tgpt-6-luna-06-fiction-literary\tcalque\t玄関",
        ));
    eval_command()
        .args([
            "coverage",
            "eval/slop-2026-11-06/annotations.toml",
            "--experimental",
            "--linter",
            "natural-japanese",
            "--linter-cache",
            "eval/slop-2026-11-06/linters/natural-japanese-840bd40-experimental",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "category=no_chain\t14\t15\t15\t0\t15\t15\tno_chain:15,elaborate_simile:1",
        ))
        .stdout(predicate::str::contains(
            "category=wago_nominalization\t3\t3\t3\t0\t0\t0\t-",
        ));
}

// 人の文書は調整用（dev）と評価用（holdout）に分けて比べられ、suikoの指摘を文脈つきで読める。
// 他のツールの出力は、指摘のない形式2の出力を一時ディレクトリに置いて代える。
#[test]
fn coverage_splits_human_documents_and_lists_suiko_findings() {
    let cache = tempdir().expect("temporary directory");
    let manifest = fs::read_to_string("eval/corpus.toml").expect("read corpus.toml");
    let mut human = 0;
    for block in manifest.split("[[document]]").skip(1) {
        if !block.contains("label = \"human\"") {
            continue;
        }
        human += 1;
        let id = block
            .lines()
            .find_map(|line| line.strip_prefix("id = \""))
            .and_then(|rest| rest.strip_suffix('"'))
            .expect("document id");
        fs::write(
            cache.path().join(format!("{id}.json")),
            r#"{"format":"yomiyasu-lint","format_version":2,"context":{"doc_type":"essay"},"findings":[]}"#,
        )
        .expect("write cached output");
    }
    let holdout = manifest
        .split("[[document]]")
        .filter(|block| {
            block.contains("label = \"human\"") && block.contains("split = \"holdout\"")
        })
        .count();
    for (split, documents) in [("dev", human - holdout), ("holdout", holdout)] {
        eval_command()
            .args(["coverage", "eval/corpus.toml", "--human", "--split", split])
            .args(["--linter", "yomiyasu", "--linter-cache"])
            .arg(cache.path())
            .assert()
            .success()
            .stdout(predicate::str::contains(format!(
                "split={split} documents={documents} "
            )));
    }
    eval_command()
        .args(["coverage", "eval/slop-2026-11-06/annotations.toml"])
        .args(["--split", "dev", "--linter", "yomiyasu", "--linter-cache"])
        .arg("eval/slop-2026-11-06/linters/yomiyasu-3.0.0")
        .assert()
        .failure()
        .stderr(predicate::str::contains("--human"));
    eval_command()
        .args([
            "coverage",
            "eval/slop-2026-11-06/annotations.toml",
            "--linter",
            "yomiyasu",
            "--linter-cache",
            "eval/slop-2026-11-06/linters/yomiyasu-3.0.0",
            "--documents=^sonnet-08-business-subject$",
            "--show-suiko",
            "repeated_sentence_ending",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "## suiko（実験的な規則込み）の指摘（repeated_sentence_ending）",
        ))
        .stdout(predicate::str::contains(
            "suiko\tsonnet-08-business-subject\trepeated_sentence_ending\tsentence_end_repetition\t",
        ))
        .stdout(predicate::str::contains("見直し【ます】。"));
}

// suiko meaning（LLMによる確認）の返答を保存したキャッシュだけで照合を再実行する。LLMは呼ばない。
// 依頼文の版1（claude-sonnet）と版2（claude-sonnet-v2）の値は slop-2026-11-06/README.md と合わせる。
#[test]
fn spans_replays_cached_meaning_responses_without_calling_the_llm() {
    for (cache, detected, extra) in [
        (
            "eval/slop-2026-11-06/meaning/claude-sonnet",
            "overall\tdetected=36/50",
            "unparsed=1 (sonnet-14-fiction-metaphor)",
        ),
        (
            "eval/slop-2026-11-06/meaning/claude-sonnet-v2",
            "overall\tdetected=13/50",
            "discarded=91 unparsed=0",
        ),
    ] {
        eval_command()
            .args([
                "spans",
                "eval/slop-2026-11-06/annotations.toml",
                "--no-lint",
                "--meaning-cache",
                cache,
            ])
            .assert()
            .success()
            .stdout(predicate::str::contains("lint=off"))
            .stdout(predicate::str::contains(detected))
            .stdout(predicate::str::contains(extra));
    }
    // キャッシュもコマンドもない--no-lintは、測る指摘がないので失敗する。
    eval_command()
        .args([
            "spans",
            "eval/slop-2026-11-06/annotations.toml",
            "--no-lint",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--no-lint"));
}
