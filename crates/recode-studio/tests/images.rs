//! Image providers: a drawing that repeats, and requests to a local stand-in for the service.

use base64::Engine as _;
use recode_studio::image::{
    Background, GeminiImages, ImageError, ImageKind, ImageProvider, ImageRequest, Plate, Plates,
    Reference,
};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const PNG: [u8; 33] = [
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 0,
    1, 0, 0, 0, 1, 8, 2, 0, 0, 0, 0, 0, 0, 0,
];

fn request() -> ImageRequest {
    ImageRequest {
        prompt: "a quiet harbour at dawn".into(),
        ratio: "16:9".into(),
        size: "1K".into(),
        ..ImageRequest::default()
    }
}

/// Answers every request with `status` and `body`, and keeps what it was sent.
async fn service(status: &'static str, body: String) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/v1beta/interactions",
        listener.local_addr().unwrap()
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut all = Vec::new();
            let mut part = [0u8; 8192];
            while let Ok(size) = stream.read(&mut part).await {
                all.extend_from_slice(&part[..size]);
                let text = String::from_utf8_lossy(&all).into_owned();
                let Some((head, sent)) = text.split_once("\r\n\r\n") else {
                    continue;
                };
                let length: usize = head
                    .lines()
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(|n| n.parse().unwrap())
                    })
                    .unwrap_or(0);
                if sent.len() >= length || size == 0 {
                    kept.lock().unwrap().push(text);
                    break;
                }
            }
            let answer = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    (url, seen)
}

#[tokio::test]
async fn a_drawing_is_the_same_every_time_and_says_what_it_is() {
    for kind in ["bloom", "ridges", "contours", "facets", "orbit"] {
        let mut request = request();
        request.plate = serde_json::from_value(
            serde_json::json!({"kind": kind, "palette": ["#fff", "#7aa", "#123"]}),
        )
        .unwrap();
        let first = Plates.make(&request).await.unwrap();
        assert_eq!(first, Plates.make(&request).await.unwrap());
        assert_eq!((first.provider, first.kind), ("svg", ImageKind::Svg));
        let text = String::from_utf8(first.bytes).unwrap();
        assert!(text.contains("without an image model"));
        assert!(!text.contains("NaN") && !text.contains("inf"));
        request.plate.seed = 2;
        assert_ne!(
            text.into_bytes(),
            Plates.make(&request).await.unwrap().bytes
        );
    }
}

#[tokio::test]
async fn a_request_carries_the_key_in_a_header_and_the_image_comes_back() {
    let data = base64::engine::general_purpose::STANDARD.encode(PNG);
    let body = serde_json::json!({"steps": [{"type": "thought"}, {"type": "model_output", "content": [{"type": "image", "data": data}]}],
        "usage": {"total_input_tokens": 12, "total_output_tokens": 1120}});
    let (url, seen) = service("200 OK", body.to_string()).await;
    let gemini = GeminiImages::new("secret-key".into(), None, Some(url)).unwrap();
    let mut request = request();
    request.background = Background::Transparent;
    request.references = vec![Reference {
        mime: "image/png",
        bytes: PNG.to_vec(),
    }];
    let made = gemini.make(&request).await.unwrap();
    assert_eq!(made.bytes, PNG);
    assert_eq!(made.tokens, Some((12, 1120)));
    assert!(
        made.warnings[0].contains("transparent"),
        "a colour type without alpha is noticed"
    );
    let sent = seen.lock().unwrap()[0].clone();
    assert!(sent.contains("x-goog-api-key: secret-key"));
    let json: serde_json::Value =
        serde_json::from_str(sent.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(json["response_format"]["aspect_ratio"], "16:9");
    assert_eq!(json["response_format"]["background"], "transparent");
    assert_eq!(json["input"][1]["text"], "a quiet harbour at dawn");
}

#[tokio::test]
async fn a_failure_is_reported_once_and_never_replaced_by_a_drawing() {
    let (url, seen) = service(
        "503 Service Unavailable",
        r#"{"error":{"message":"busy, key secret-key"}}"#.into(),
    )
    .await;
    let gemini = GeminiImages::new("secret-key".into(), None, Some(url)).unwrap();
    let error = gemini.make(&request()).await.unwrap_err();
    assert!(
        matches!(&error, ImageError::Refused { status: 503, .. }),
        "{error}"
    );
    assert!(!error.to_string().contains("secret-key"));
    assert_eq!(seen.lock().unwrap().len(), 1, "sent once");

    let (url, _) = service("200 OK", r#"{"steps":[{"type":"model_output","content":[{"type":"text","text":"I cannot draw that."}]}]}"#.into()).await;
    let gemini = GeminiImages::new("k".into(), None, Some(url)).unwrap();
    let error = gemini.make(&request()).await.unwrap_err().to_string();
    assert!(error.contains("I cannot draw that."), "{error}");
}

#[tokio::test]
async fn bad_requests_and_plain_http_are_refused_before_sending() {
    assert!(GeminiImages::new("k".into(), None, Some("http://example.com/x".into())).is_err());
    let mut bad = request();
    bad.ratio = "7:3".into();
    assert!(matches!(
        Plates.make(&bad).await,
        Err(ImageError::Request(_))
    ));
    let mut bad = request();
    bad.plate = Plate {
        palette: vec!["#fff".into()],
        ..Plate::default()
    };
    assert!(Plates.make(&bad).await.is_err());
}
