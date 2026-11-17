use recode_core::{Decider, DecisionOption, DecisionRequest};
use recode_decider::{Case, Observation, StrandsDecider, report, validate_case};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn request() -> DecisionRequest {
    DecisionRequest {
        state: "test request".into(),
        question: "Pick one".into(),
        options: vec![
            DecisionOption {
                name: "z".into(),
                description: None,
            },
            DecisionOption {
                name: "a".into(),
                description: Some("first".into()),
            },
        ],
    }
}
fn observation(id: &str, expected: &str, choice: &str, confidence: f64) -> Observation {
    Observation {
        id: id.into(),
        expected: expected.into(),
        choice: choice.into(),
        confidence,
        elapsed_ms: 10.0,
        model: None,
        input_tokens: None,
        output_tokens: None,
    }
}

async fn server(status: &str, body: &str) -> (String, tokio::task::JoinHandle<serde_json::Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/systemone", listener.local_addr().unwrap());
    let status = status.to_owned();
    let body = body.to_owned();
    let task = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut data = Vec::new();
        let mut buf = [0; 4096];
        let (header_len, length) = loop {
            let n = stream.read(&mut buf).await.unwrap();
            assert!(n > 0);
            data.extend_from_slice(&buf[..n]);
            if let Some(end) = data.windows(4).position(|x| x == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&data[..end]);
                assert!(headers.starts_with("POST /v1/systemone HTTP/1.1"));
                let len = headers
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(|s| s.parse::<usize>().unwrap())
                    })
                    .unwrap();
                break (end + 4, len);
            }
        };
        while data.len() - header_len < length {
            let n = stream.read(&mut buf).await.unwrap();
            assert!(n > 0);
            data.extend_from_slice(&buf[..n]);
        }
        let received = serde_json::from_slice(&data[header_len..header_len + length]).unwrap();
        let reply = format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(reply.as_bytes()).await.unwrap();
        received
    });
    (url, task)
}

#[tokio::test]
async fn sends_choice_request_and_reads_response() {
    let body = r#"{"model":"test-model","answers":{"decision":{"type":"choice","choice":"a","probabilities":{"a":0.8,"z":0.2},"confidence":0.6}},"usage":{"input_tokens":12,"output_tokens":1},"latency_ms":42.0}"#;
    let (url, server) = server("200 OK", body).await;
    let decider = StrandsDecider::new(&url, Duration::from_secs(2)).unwrap();
    let result = decider.decide(&request()).await.unwrap();
    assert_eq!(result.choice, "a");
    assert_eq!(result.usage.input_tokens, Some(12));
    let got = server.await.unwrap();
    assert_eq!(
        got,
        serde_json::json!({"state":"test request", "questions":{"decision":{"type":"choice","instructions":"Pick one","criteria":{"a":"first","z":null}}}})
    );
}

#[tokio::test]
async fn rejects_bad_output_and_http_error() {
    let body = r#"{"model":"m","answers":{"decision":{"type":"choice","choice":"z","probabilities":{"a":0.8,"z":0.2},"confidence":0.6}}}"#;
    let (url, task) = server("200 OK", body).await;
    let error = StrandsDecider::new(&url, Duration::from_secs(2))
        .unwrap()
        .decide(&request())
        .await
        .unwrap_err();
    assert!(matches!(error, recode_core::DecisionError::Protocol(_)));
    task.await.unwrap();
    let (url, task) = server("503 Service Unavailable", "{} ").await;
    let error = StrandsDecider::new(&url, Duration::from_secs(2))
        .unwrap()
        .decide(&request())
        .await
        .unwrap_err();
    assert!(matches!(error, recode_core::DecisionError::Http(503)));
    task.await.unwrap();
}

#[test]
fn rejects_remote_endpoints_and_invalid_cases() {
    for url in [
        "http://example.com/v1/systemone",
        "http://127.0.0.1:8000/other",
        "http://localhost/v1/systemone?key=secret",
        "http://user@localhost/v1/systemone",
    ] {
        assert!(StrandsDecider::new(url, Duration::from_secs(1)).is_err());
    }
    let mut req = request();
    req.options[1].name = "z".into();
    assert!(
        validate_case(&Case {
            id: "1".into(),
            request: req,
            expected: "z".into()
        })
        .is_err()
    );
    let cases: Vec<Case> = serde_json::from_str(include_str!("../eval/cases.json")).unwrap();
    for case in cases {
        validate_case(&case).unwrap();
    }
}

#[test]
fn metrics_preserve_unknowns_and_measure_threshold_accuracy() {
    let rows = vec![
        observation("1", "a", "a", 0.9),
        observation("2", "a", "z", 0.8),
        observation("3", "z", "a", 0.2),
    ];
    let result = report(rows, 0.8).unwrap();
    assert_eq!(result.accuracy, Some(1.0 / 3.0));
    assert_eq!(result.coverage, Some(2.0 / 3.0));
    assert_eq!(result.accepted_accuracy, Some(0.5));
    let empty = report(vec![], 0.9).unwrap();
    assert_eq!(empty.accuracy, None);
    assert_eq!(empty.mean_elapsed_ms, None);
    assert!(report(vec![observation("1", "a", "a", 1.2)], 0.8).is_err());
}

#[tokio::test]
async fn evaluation_cli_runs_cases_and_reports_observations() {
    let body = r#"{"model":"test-model","answers":{"decision":{"type":"choice","choice":"a","probabilities":{"a":0.8,"z":0.2},"confidence":0.6}}}"#;
    let (url, task) = server("200 OK", body).await;
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("cases.json");
    let cases = vec![Case {
        id: "case-1".into(),
        request: request(),
        expected: "a".into(),
    }];
    std::fs::write(&file, serde_json::to_vec(&cases).unwrap()).unwrap();
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_recode-decider-eval"))
        .arg("run")
        .arg(&file)
        .arg(&url)
        .arg("0.5")
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["cases"], 1);
    assert_eq!(report["accuracy"], 1.0);
    assert_eq!(
        report["observations"][0]["input_tokens"],
        serde_json::Value::Null
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("test request"));
    task.await.unwrap();
}
