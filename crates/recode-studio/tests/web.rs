//! Reading pages and searching, against stand-ins on this machine.

use recode_studio::web::{Fetcher, Search, SearchService, WebError, is_public};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Serves by path: (path, status line and headers, body). Returns the base address and requests.
async fn site(pages: Vec<(&'static str, String, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buffer = vec![0u8; 65536];
            let size = stream.read(&mut buffer).await.unwrap_or(0);
            let text = String::from_utf8_lossy(&buffer[..size]).into_owned();
            let path = text.split(' ').nth(1).unwrap_or("").to_string();
            kept.lock().unwrap().push(text);
            let (head, body) = pages
                .iter()
                .find(|page| path.split('?').next() == Some(page.0))
                .map_or(("404 Not Found".to_string(), String::new()), |page| {
                    (page.1.clone(), page.2.clone())
                });
            let answer = format!(
                "HTTP/1.1 {head}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    (base, seen)
}

fn open() -> Fetcher {
    Fetcher {
        allow_private: true,
        max_bytes: 2000,
    }
}

#[tokio::test]
async fn a_page_is_read_after_a_redirect_and_long_ones_are_cut() {
    let long = format!("<p>{}</p>", "word ".repeat(900));
    let (base, _) = site(vec![
        ("/old", "302 Found\r\nlocation: /new".into(), String::new()),
        (
            "/new",
            "200 OK\r\ncontent-type: text/html".into(),
            "<title>T</title><p>The figure is 42 units as measured in the third trial.</p>".into(),
        ),
        ("/long", "200 OK\r\ncontent-type: text/html".into(), long),
        (
            "/pdf",
            "200 OK\r\ncontent-type: application/pdf".into(),
            "%PDF".into(),
        ),
        (
            "/empty",
            "200 OK\r\ncontent-type: text/html".into(),
            "<div id=root></div>".into(),
        ),
    ])
    .await;
    let page = open().page(&format!("{base}/old")).await.unwrap();
    assert_eq!((page.title.as_str(), page.cut), ("T", false));
    assert!(page.url.ends_with("/new") && page.text.contains("42 units"));
    assert!(open().page(&format!("{base}/long")).await.unwrap().cut);
    assert!(matches!(
        open().page(&format!("{base}/pdf")).await,
        Err(WebError::Unreadable(_))
    ));
    assert!(
        open()
            .page(&format!("{base}/empty"))
            .await
            .unwrap_err()
            .to_string()
            .contains("scripts")
    );
    assert!(matches!(
        open().page(&format!("{base}/none")).await,
        Err(WebError::Status { status: 404, .. })
    ));
}

#[tokio::test]
async fn addresses_on_this_machine_or_network_are_refused_unless_allowed() {
    let (base, seen) = site(vec![]).await;
    let closed = Fetcher {
        allow_private: false,
        max_bytes: 2000,
    };
    for address in [
        base.as_str(),
        "http://localhost/x",
        "http://169.254.169.254/latest",
        "http://[::1]/",
        "http://[::ffff:10.0.0.1]/",
        "http://2130706433/",
        "http://db.internal/",
    ] {
        assert!(
            matches!(closed.page(address).await, Err(WebError::Private(_))),
            "{address}"
        );
    }
    for address in [
        "file:///etc/passwd",
        "ftp://example.com/",
        "http://user:pw@example.com/",
        "nonsense",
    ] {
        assert!(
            matches!(closed.page(address).await, Err(WebError::Address(_))),
            "{address}"
        );
    }
    assert!(seen.lock().unwrap().is_empty());
    for (ip, public) in [
        ("8.8.8.8", true),
        ("2606:4700::1111", true),
        ("100.64.1.1", false),
        ("fd00::1", false),
        ("fe80::1", false),
        ("64:ff9b::a00:1", false),
        ("2002:0a00:0001::1", false),
        ("0.0.0.0", false),
    ] {
        assert_eq!(is_public(ip.parse().unwrap()), public, "{ip}");
    }
}

#[tokio::test]
async fn each_search_service_is_asked_its_own_way() {
    let json = "200 OK\r\ncontent-type: application/json".to_string();
    let (base, seen) = site(vec![
        ("/brave", json.clone(), r#"{"web":{"results":[{"title":"A <b>x</b>","url":"https://a.example/","description":"d &amp; e","page_age":"2031-01-01"}]}}"#.into()),
        ("/tavily", json.clone(), r#"{"results":[{"title":"B","url":"https://b.example/","content":"c"}]}"#.into()),
        ("/exa", json.clone(), r#"{"results":[{"title":"C","url":"https://c.example/","highlights":["h1","h2"],"publishedDate":"2030"}]}"#.into()),
        ("/search", json, r#"{"results":[{"title":"D","url":"https://d.example/","content":"s"}]}"#.into()),
    ]).await;
    let search = |service, path: &str| Search {
        service,
        key: Some("sekret".into()),
        url: Some(format!("{base}{path}")),
    };
    let brave = search(SearchService::Brave, "/brave")
        .find("a b", 3)
        .await
        .unwrap();
    assert_eq!(
        (
            brave[0].title.as_str(),
            brave[0].text.as_str(),
            brave[0].published.as_str()
        ),
        ("A x", "d & e", "2031-01-01")
    );
    assert_eq!(
        search(SearchService::Tavily, "/tavily")
            .find("a b", 3)
            .await
            .unwrap()[0]
            .text,
        "c"
    );
    assert_eq!(
        search(SearchService::Exa, "/exa")
            .find("a b", 3)
            .await
            .unwrap()[0]
            .text,
        "h1 ... h2"
    );
    assert_eq!(
        search(SearchService::Searxng, "")
            .find("a b", 3)
            .await
            .unwrap()[0]
            .title,
        "D"
    );
    let sent = seen.lock().unwrap().join("\n").to_ascii_lowercase();
    for part in [
        "x-subscription-token: sekret",
        "authorization: bearer sekret",
        "x-api-key: sekret",
        "/search?q=a+b&format=json",
    ] {
        assert!(sent.contains(part), "{part}");
    }
    let missing = Search {
        service: SearchService::Brave,
        key: None,
        url: Some(base),
    };
    assert!(
        missing
            .find("x", 1)
            .await
            .unwrap_err()
            .to_string()
            .contains("search_key_env")
    );
}
