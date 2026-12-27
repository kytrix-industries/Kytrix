use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime},
};

use bytes::Bytes;
use http::{
    HeaderValue, StatusCode,
    header::{CONTENT_TYPE, LOCATION},
};
use kytrix_model::{error::KytrixError, ports::MediaStore};
use proptest::prelude::*;
use smol_str::SmolStr;
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    runtime::{Handle, Runtime},
    sync::Notify,
};
use tokio_util::sync::CancellationToken;
use transport::hub::{TransportHub, TransportPolicy};
use url::Url;

use crate::{
    avatar::{
        AvatarMediaStore, AvatarStoreConfig, DEFAULT_AVATAR_MAX_BYTES, DEFAULT_AVATAR_MAX_FILES,
        DEFAULT_AVATAR_MAX_REDIRECTS, DEFAULT_AVATAR_OVERALL_DEADLINE, MAX_AVATAR_BODY_BYTES,
        MAX_AVATAR_URL_BYTES, check_avatar_status, default_avatar_cache_dir, is_allowed_avatar_url,
    },
    fake_server_tests::{FakeHttpReply, FakeKytrixServer},
    media_cache::cache_path_for,
};

fn test_rt() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build avatar test runtime")
    })
}

fn test_handle() -> Handle {
    test_rt().handle().clone()
}

fn plaintext_transport() -> Arc<TransportHub> {
    Arc::new(TransportHub::new(TransportPolicy {
        allow_plaintext: true,
        extra_root_certificates: Vec::new(),
        user_agent: SmolStr::new_static("KytrixAvatarTest/0.1"),
    }))
}

#[test]
fn avatar_url_allowlist_and_config_defaults() {
    let dir = default_avatar_cache_dir();
    assert!(dir.ends_with("avatars"));

    let cfg = AvatarStoreConfig::default();
    assert_eq!(cfg.overall_deadline, DEFAULT_AVATAR_OVERALL_DEADLINE);
    assert_eq!(cfg.overall_deadline, Duration::from_secs(10));
    assert_eq!(cfg.max_body_bytes, MAX_AVATAR_BODY_BYTES);
    assert_eq!(cfg.max_body_bytes, 2 * 1024 * 1024);
    assert_eq!(cfg.max_redirects, DEFAULT_AVATAR_MAX_REDIRECTS);
    assert_eq!(cfg.max_redirects, 3);
    assert_eq!(cfg.max_cache_files, DEFAULT_AVATAR_MAX_FILES);
    assert_eq!(cfg.max_cache_files, 64);
    assert_eq!(cfg.max_cache_bytes, DEFAULT_AVATAR_MAX_BYTES);
    assert_eq!(cfg.max_cache_bytes, 16 * 1024 * 1024);

    let default_store = AvatarMediaStore::new(plaintext_transport());
    assert_eq!(default_store.cache_dir(), dir);

    for allowed in [
        "https://lh3.googleusercontent.com/a/ACg8ocK123",
        "https://lh4.googleusercontent.com:443/a/1",
        "https://avatars.githubusercontent.com/u/583231?v=4",
        "https://cdn.discordapp.com/avatars/123456/abcdef.png?size=256",
        "https://t.me/i/userpic/320/alice.jpg",
        "https://cdn1.telesco.pe/file/alice.jpg",
        "https://cdn4.cdn-telegram.org/file/alice.jpg",
        "https://pbs.twimg.com/profile_images/1/a_200x200.jpg",
        "https://abs.twimg.com/sticky/default_profile_images/default_profile_200x200.png",
        "https://graph.microsoft.com/v1.0/me/photo/$value",
        "https://cid-123.users.storage.live.com/avatar.jpg",
    ] {
        let parsed = Url::parse(allowed).unwrap();
        assert!(
            is_allowed_avatar_url(&parsed),
            "expected allowed: {allowed}"
        );
    }

    for rejected in [
        "http://avatars.githubusercontent.com/u/1",
        "https://avatars.githubusercontent.com:8443/u/1",
        "https://user@avatars.githubusercontent.com/u/1",
        "https://:pass@avatars.githubusercontent.com/u/1",
        "https://googleusercontent.com/a.png",
        "https://evilgoogleusercontent.com/a.png",
        "https://lh3.googleusercontent.com./a.png",
        "https://telesco.pe/a.png",
        "https://cdn-telegram.org/a.png",
        "https://microsoft.com/a.png",
        "https://live.com/a.png",
        "https://127.0.0.1/a.png",
        "https://evil.example/a.png",
        "ftp://avatars.githubusercontent.com/u/1",
    ] {
        let parsed = Url::parse(rejected).unwrap();
        assert!(
            !is_allowed_avatar_url(&parsed),
            "expected rejected: {rejected}"
        );
    }

    let too_long = format!(
        "https://avatars.githubusercontent.com/{}",
        "a".repeat(MAX_AVATAR_URL_BYTES)
    );
    assert!(!is_allowed_avatar_url(&Url::parse(&too_long).unwrap()));

    assert_eq!(check_avatar_status(StatusCode::OK), Ok(()));
    assert_eq!(
        check_avatar_status(StatusCode::NOT_FOUND),
        Err(KytrixError::NotFound)
    );
    assert_eq!(
        check_avatar_status(StatusCode::TOO_MANY_REQUESTS),
        Err(KytrixError::RateLimited)
    );
    assert_eq!(
        check_avatar_status(StatusCode::BAD_GATEWAY),
        Err(KytrixError::UpstreamUnavailable)
    );
    assert!(matches!(
        check_avatar_status(StatusCode::FORBIDDEN),
        Err(KytrixError::Protocol { .. })
    ));
}

proptest! {
    #[test]
    fn proptest_avatar_url_allowlist(
        scheme in prop_oneof![Just("https"), Just("http"), Just("ftp")],
        sub in "[a-z0-9-]{1,12}",
        host in prop_oneof![
            Just("googleusercontent.com"),
            Just("telesco.pe"),
            Just("cdn-telegram.org"),
            Just("microsoft.com"),
            Just("live.com"),
            Just("evilgoogleusercontent.com"),
            Just("evil.example"),
        ],
        port in prop_oneof![Just(""), Just(":443"), Just(":8443")],
        userinfo in prop_oneof![Just(""), Just("u@"), Just("u:p@")],
        path in "[a-zA-Z0-9/_.-]{1,24}",
    ) {
        let raw = format!("{scheme}://{userinfo}{sub}.{host}{port}/{path}");
        if let Ok(url) = Url::parse(&raw) {
            let expected = scheme == "https"
                && userinfo.is_empty()
                && port != ":8443"
                && matches!(
                    host,
                    "googleusercontent.com"
                        | "telesco.pe"
                        | "cdn-telegram.org"
                        | "microsoft.com"
                        | "live.com"
                );
            prop_assert_eq!(is_allowed_avatar_url(&url), expected);
        }
    }
}

#[test]
fn avatar_fetch_cache_hit_bypass_errors_redirects_and_eviction() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let base = server.http_base_url();
        let base_host = Url::parse(base.as_str())
            .unwrap()
            .host_str()
            .unwrap()
            .to_owned();

        {
            let mut st = server.state().lock();
            st.media_routes.insert(
                SmolStr::new_static("/avatar1.png"),
                FakeHttpReply::status_body(StatusCode::OK, Bytes::from_static(b"png-avatar-one")),
            );
            st.media_routes.insert(
                SmolStr::new_static("/avatar2.png"),
                FakeHttpReply::status_body(StatusCode::OK, Bytes::from_static(b"png-avatar-two")),
            );
            st.media_routes.insert(
                SmolStr::new_static("/avatar3.png"),
                FakeHttpReply::status_body(StatusCode::OK, Bytes::from_static(b"png-avatar-three")),
            );
            st.media_routes.insert(
                SmolStr::new_static("/redir"),
                FakeHttpReply {
                    status: StatusCode::FOUND,
                    headers: vec![(LOCATION, HeaderValue::from_static("/avatar1.png"))],
                    body: Bytes::new(),
                    delay: Duration::ZERO,
                },
            );
            st.media_routes.insert(
                SmolStr::new_static("/redir-hop1"),
                FakeHttpReply {
                    status: StatusCode::FOUND,
                    headers: vec![(LOCATION, HeaderValue::from_static("/redir-hop2"))],
                    body: Bytes::new(),
                    delay: Duration::ZERO,
                },
            );
            st.media_routes.insert(
                SmolStr::new_static("/redir-hop2"),
                FakeHttpReply {
                    status: StatusCode::FOUND,
                    headers: vec![(LOCATION, HeaderValue::from_static("/redir-hop3"))],
                    body: Bytes::new(),
                    delay: Duration::ZERO,
                },
            );
            st.media_routes.insert(
                SmolStr::new_static("/redir-hop3"),
                FakeHttpReply {
                    status: StatusCode::FOUND,
                    headers: vec![(LOCATION, HeaderValue::from_static("/redir-hop4"))],
                    body: Bytes::new(),
                    delay: Duration::ZERO,
                },
            );
            st.media_routes.insert(
                SmolStr::new_static("/redir-hop4"),
                FakeHttpReply {
                    status: StatusCode::FOUND,
                    headers: vec![(LOCATION, HeaderValue::from_static("/avatar1.png"))],
                    body: Bytes::new(),
                    delay: Duration::ZERO,
                },
            );
            st.media_routes.insert(
                SmolStr::new_static("/redir-evil"),
                FakeHttpReply {
                    status: StatusCode::FOUND,
                    headers: vec![(
                        LOCATION,
                        HeaderValue::from_static("https://evil.example/a.png"),
                    )],
                    body: Bytes::new(),
                    delay: Duration::ZERO,
                },
            );
            st.media_routes.insert(
                SmolStr::new_static("/empty"),
                FakeHttpReply::status_body(StatusCode::OK, Bytes::new()),
            );
            st.media_routes.insert(
                SmolStr::new_static("/big"),
                FakeHttpReply::status_body(StatusCode::OK, Bytes::from(vec![b'x'; 256])),
            );
            st.media_routes.insert(
                SmolStr::new_static("/429"),
                FakeHttpReply::status_body(StatusCode::TOO_MANY_REQUESTS, Bytes::new()),
            );
            st.media_routes.insert(
                SmolStr::new_static("/500"),
                FakeHttpReply::status_body(StatusCode::INTERNAL_SERVER_ERROR, Bytes::new()),
            );
            st.media_routes.insert(
                SmolStr::new_static("/403"),
                FakeHttpReply::status_body(StatusCode::FORBIDDEN, Bytes::new()),
            );
            st.media_routes.insert(
                SmolStr::new_static("/slow"),
                FakeHttpReply {
                    status: StatusCode::OK,
                    headers: Vec::new(),
                    body: Bytes::from_static(b"late"),
                    delay: Duration::from_millis(1500),
                },
            );
        }

        let tmp = TempDir::new().unwrap();
        let allowlist: Arc<dyn Fn(&Url) -> bool + Send + Sync> =
            Arc::new(move |u: &Url| u.host_str() == Some(base_host.as_str()));
        let store = AvatarMediaStore::with_config(
            plaintext_transport(),
            tmp.path().join("avatars"),
            AvatarStoreConfig {
                overall_deadline: Duration::from_secs(5),
                max_body_bytes: 128,
                max_redirects: 3,
                max_cache_files: 2,
                max_cache_bytes: 1024,
                url_allowlist: Arc::clone(&allowlist),
            },
        );
        let slow_store = AvatarMediaStore::with_config(
            plaintext_transport(),
            tmp.path().join("avatars_slow"),
            AvatarStoreConfig {
                overall_deadline: Duration::from_millis(200),
                max_body_bytes: 128,
                max_redirects: 3,
                max_cache_files: 2,
                max_cache_bytes: 1024,
                url_allowlist: allowlist,
            },
        );
        let cancel = CancellationToken::new();

        assert!(matches!(
            store.fetch(&"a".repeat(2050), false, &cancel).await,
            Err(KytrixError::InvalidArgument { .. })
        ));
        assert!(matches!(
            store.fetch("not a url", false, &cancel).await,
            Err(KytrixError::InvalidArgument { .. })
        ));
        assert!(matches!(
            store
                .fetch(
                    &format!("{base}/avatar1.png").replace("http://", "http://user@"),
                    false,
                    &cancel
                )
                .await,
            Err(KytrixError::InvalidArgument { .. })
        ));
        assert!(matches!(
            store
                .fetch(
                    &format!("{base}/avatar1.png").replace("http://", "http://@"),
                    false,
                    &cancel
                )
                .await,
            Err(KytrixError::InvalidArgument { .. })
        ));
        assert!(matches!(
            store
                .fetch("https://evil.example/a.png", false, &cancel)
                .await,
            Err(KytrixError::InvalidArgument { .. })
        ));

        let pre_cancel = CancellationToken::new();
        pre_cancel.cancel();
        let url1 = format!("{base}/avatar1.png");
        assert_eq!(
            store.fetch(&url1, false, &pre_cancel).await,
            Err(KytrixError::Cancelled)
        );

        let b1 = store.fetch(&url1, false, &cancel).await.expect("fetch 1");
        assert_eq!(b1.as_ref(), b"png-avatar-one");
        let cached_path1 = cache_path_for(store.cache_dir(), &url1);
        assert!(cached_path1.exists());
        let mut entries = tokio::fs::read_dir(store.cache_dir()).await.unwrap();
        while let Some(entry) = entries.next_entry().await.unwrap() {
            assert_ne!(
                entry.path().extension().and_then(|e| e.to_str()),
                Some("tmp")
            );
        }

        server.state().lock().media_routes.insert(
            SmolStr::new_static("/avatar1.png"),
            FakeHttpReply::status_body(StatusCode::OK, Bytes::from_static(b"png-avatar-updated")),
        );
        let hit = store.fetch(&url1, false, &cancel).await.expect("cache hit");
        assert_eq!(hit.as_ref(), b"png-avatar-one");

        let bypassed = store
            .fetch(&url1, true, &cancel)
            .await
            .expect("bypass cache");
        assert_eq!(bypassed.as_ref(), b"png-avatar-updated");

        store.evict(&url1).await;
        assert!(!cached_path1.exists());

        let rb = store
            .fetch(&format!("{base}/redir"), false, &cancel)
            .await
            .expect("redirect ok");
        assert_eq!(rb.as_ref(), b"png-avatar-updated");

        let rb3 = store
            .fetch(&format!("{base}/redir-hop2"), false, &cancel)
            .await
            .expect("3 redirects within limit ok");
        assert_eq!(rb3.as_ref(), b"png-avatar-updated");

        assert!(matches!(
            store
                .fetch(&format!("{base}/redir-hop1"), false, &cancel)
                .await,
            Err(KytrixError::Protocol { .. })
        ));
        assert!(matches!(
            store
                .fetch(&format!("{base}/redir-evil"), false, &cancel)
                .await,
            Err(KytrixError::Protocol { .. })
        ));
        assert!(matches!(
            store.fetch(&format!("{base}/empty"), false, &cancel).await,
            Err(KytrixError::Protocol { .. })
        ));
        assert!(matches!(
            store.fetch(&format!("{base}/big"), false, &cancel).await,
            Err(KytrixError::Protocol { .. })
        ));
        assert_eq!(
            store
                .fetch(&format!("{base}/missing"), false, &cancel)
                .await,
            Err(KytrixError::NotFound)
        );
        assert_eq!(
            store.fetch(&format!("{base}/429"), false, &cancel).await,
            Err(KytrixError::RateLimited)
        );
        assert_eq!(
            store.fetch(&format!("{base}/500"), false, &cancel).await,
            Err(KytrixError::UpstreamUnavailable)
        );
        assert!(matches!(
            store.fetch(&format!("{base}/403"), false, &cancel).await,
            Err(KytrixError::Protocol { .. })
        ));
        assert_eq!(
            slow_store
                .fetch(&format!("{base}/slow"), false, &cancel)
                .await,
            Err(KytrixError::Timeout)
        );

        let url2 = format!("{base}/avatar2.png");
        let url3 = format!("{base}/avatar3.png");
        let _ = store.fetch(&url1, false, &cancel).await.unwrap();
        let old_file = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&cached_path1)
            .await
            .unwrap();
        old_file
            .set_modified(SystemTime::now() - Duration::from_secs(60))
            .await
            .unwrap();
        drop(old_file);

        let _ = store.fetch(&url2, false, &cancel).await.unwrap();
        let _ = store.fetch(&url3, false, &cancel).await.unwrap();
        assert!(!cached_path1.exists());
        assert!(cache_path_for(store.cache_dir(), &url2).exists());
        assert!(cache_path_for(store.cache_dir(), &url3).exists());

        let dir_target = tmp.path().join("target_is_dir");
        tokio::fs::create_dir_all(&dir_target).await.unwrap();
        assert!(store.store_cached(&dir_target, b"abc").await.is_err());
    });
}

#[test]
fn avatar_singleflight_deduplication_and_cancellation() {
    test_rt().block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let first_req_entered = Arc::new(Notify::new());
        let first_req_release = Arc::new(Notify::new());

        let srv_hits = Arc::clone(&hits);
        let srv_entered = Arc::clone(&first_req_entered);
        let srv_release = Arc::clone(&first_req_release);
        let server_task = test_handle().spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let srv_hits = Arc::clone(&srv_hits);
                let srv_entered = Arc::clone(&srv_entered);
                let srv_release = Arc::clone(&srv_release);
                test_handle().spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let hit_num = srv_hits.fetch_add(1, Ordering::SeqCst);
                    if req.contains("GET /dedup.png") {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        let body = b"dedup-png-bytes";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.write_all(body).await;
                    } else if req.contains("GET /dedup-404.png") {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        let _ = stream
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    } else if req.contains("GET /leader-cancel.png") {
                        if hit_num == 0 {
                            srv_entered.notify_one();
                            srv_release.notified().await;
                        }
                        let body = b"recovered-after-leader-cancel";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.write_all(body).await;
                    }
                });
            }
        });

        let tmp = TempDir::new().unwrap();
        let store = Arc::new(AvatarMediaStore::with_config(
            plaintext_transport(),
            tmp.path().join("sf"),
            AvatarStoreConfig {
                overall_deadline: Duration::from_secs(2),
                url_allowlist: Arc::new(move |u: &Url| u.host_str() == Some("127.0.0.1")),
                ..AvatarStoreConfig::default()
            },
        ));

        let url_ok = format!("http://{addr}/dedup.png");
        let cancel = CancellationToken::new();
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let s = Arc::clone(&store);
            let u = url_ok.clone();
            let c = cancel.clone();
            tasks.push(test_handle().spawn(async move { s.fetch(&u, false, &c).await }));
        }
        let waiter_cancel = CancellationToken::new();
        waiter_cancel.cancel();
        assert_eq!(
            store.fetch(&url_ok, false, &waiter_cancel).await,
            Err(KytrixError::Cancelled)
        );
        for task in tasks {
            let res = task.await.unwrap().expect("singleflight ok");
            assert_eq!(res.as_ref(), b"dedup-png-bytes");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        hits.store(0, Ordering::SeqCst);
        let url_404 = format!("http://{addr}/dedup-404.png");
        let mut err_tasks = Vec::new();
        for _ in 0..6 {
            let s = Arc::clone(&store);
            let u = url_404.clone();
            let c = cancel.clone();
            err_tasks.push(test_handle().spawn(async move { s.fetch(&u, false, &c).await }));
        }
        for task in err_tasks {
            assert_eq!(task.await.unwrap(), Err(KytrixError::NotFound));
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        hits.store(0, Ordering::SeqCst);
        let url_handoff = format!("http://{addr}/leader-cancel.png");
        let leader_cancel = CancellationToken::new();
        let s1 = Arc::clone(&store);
        let u1 = url_handoff.clone();
        let c1 = leader_cancel.clone();
        let t1 = test_handle().spawn(async move { s1.fetch(&u1, false, &c1).await });

        first_req_entered.notified().await;
        let s2 = Arc::clone(&store);
        let u2 = url_handoff.clone();
        let c2 = CancellationToken::new();
        let t2 = test_handle().spawn(async move { s2.fetch(&u2, false, &c2).await });

        tokio::time::sleep(Duration::from_millis(15)).await;
        let waiter_cancel2 = CancellationToken::new();
        let s3 = Arc::clone(&store);
        let u3 = url_handoff.clone();
        let c3 = waiter_cancel2.clone();
        let t3 = test_handle().spawn(async move { s3.fetch(&u3, false, &c3).await });
        tokio::time::sleep(Duration::from_millis(10)).await;
        waiter_cancel2.cancel();
        assert_eq!(t3.await.unwrap(), Err(KytrixError::Cancelled));

        leader_cancel.cancel();
        assert_eq!(t1.await.unwrap(), Err(KytrixError::Cancelled));
        first_req_release.notify_one();

        let handed_off = t2.await.unwrap().expect("waiter takes over");
        assert_eq!(handed_off.as_ref(), b"recovered-after-leader-cancel");

        server_task.abort();
    });
}

#[test]
fn avatar_chunked_oversized_and_redirect_host_or_userinfo_rejected() {
    test_rt().block_on(async {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();
        let ok_hits = Arc::new(AtomicUsize::new(0));
        let srv_ok_hits = Arc::clone(&ok_hits);

        let server_task = test_handle().spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let srv_ok_hits = Arc::clone(&srv_ok_hits);
                test_handle().spawn(async move {
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.contains("GET /chunked-oversized.png") {
                        let _ = stream
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                        let chunk1 = vec![b'a'; 80];
                        let chunk2 = vec![b'b'; 80];
                        let _ = stream.write_all(b"50\r\n").await;
                        let _ = stream.write_all(&chunk1).await;
                        let _ = stream.write_all(b"\r\n50\r\n").await;
                        let _ = stream.write_all(&chunk2).await;
                        let _ = stream.write_all(b"\r\n0\r\n\r\n").await;
                    } else if req.contains("GET /redir-loopback.png") {
                        let _ = stream
                            .write_all(
                                b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1/avatar1.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                    } else if req.contains("GET /redir-userinfo.png") {
                        let resp = format!(
                            "HTTP/1.1 302 Found\r\nLocation: http://user@127.0.0.1:{port}/ok.png\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                    } else if req.contains("GET /ok.png") {
                        srv_ok_hits.fetch_add(1, Ordering::SeqCst);
                        let _ = stream
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                            .await;
                    }
                });
            }
        });

        let tmp = TempDir::new().unwrap();
        let store = AvatarMediaStore::with_config(
            plaintext_transport(),
            tmp.path().join("edge"),
            AvatarStoreConfig {
                overall_deadline: Duration::from_secs(2),
                max_body_bytes: 128,
                url_allowlist: Arc::new(move |u: &Url| {
                    u.host_str() == Some("127.0.0.1") && u.port() == Some(port)
                }),
                ..AvatarStoreConfig::default()
            },
        );
        let cancel = CancellationToken::new();

        assert!(matches!(
            store
                .fetch(&format!("http://{addr}/chunked-oversized.png"), false, &cancel)
                .await,
            Err(KytrixError::Protocol { .. })
        ));
        assert!(matches!(
            store
                .fetch(&format!("http://{addr}/redir-loopback.png"), false, &cancel)
                .await,
            Err(KytrixError::Protocol { .. })
        ));
        assert!(matches!(
            store
                .fetch(&format!("http://{addr}/redir-userinfo.png"), false, &cancel)
                .await,
            Err(KytrixError::Protocol { .. })
        ));
        assert_eq!(ok_hits.load(Ordering::SeqCst), 0);

        server_task.abort();
    });
}

#[test]
fn avatar_rejects_html_content_type_raw_whitespace_and_recovers_corrupt_cache() {
    test_rt().block_on(async {
        let server = FakeKytrixServer::start(test_handle()).await;
        let base = server.http_base_url();
        let base_host = Url::parse(base.as_str())
            .unwrap()
            .host_str()
            .unwrap()
            .to_owned();
        {
            let mut st = server.state().lock();
            st.media_routes.insert(
                SmolStr::new_static("/html.png"),
                FakeHttpReply {
                    status: StatusCode::OK,
                    headers: vec![(CONTENT_TYPE, HeaderValue::from_static("text/html"))],
                    body: Bytes::from_static(b"<html>bad</html>"),
                    delay: Duration::ZERO,
                },
            );
            st.media_routes.insert(
                SmolStr::new_static("/good.png"),
                FakeHttpReply {
                    status: StatusCode::OK,
                    headers: vec![(CONTENT_TYPE, HeaderValue::from_static("image/png"))],
                    body: Bytes::from_static(b"real-png"),
                    delay: Duration::ZERO,
                },
            );
        }

        let tmp = TempDir::new().unwrap();
        let store = AvatarMediaStore::with_config(
            plaintext_transport(),
            tmp.path().join("avatars_ct"),
            AvatarStoreConfig {
                overall_deadline: Duration::from_secs(2),
                max_body_bytes: 64,
                url_allowlist: Arc::new(move |u: &Url| u.host_str() == Some(base_host.as_str())),
                ..AvatarStoreConfig::default()
            },
        );
        let cancel = CancellationToken::new();

        for bad in [format!(" {base}/good.png"), format!("{base}/good.png\r")] {
            assert!(matches!(
                store.fetch(&bad, false, &cancel).await,
                Err(KytrixError::InvalidArgument { .. })
            ));
        }

        assert!(matches!(
            store
                .fetch(&format!("{base}/html.png"), false, &cancel)
                .await,
            Err(KytrixError::Protocol { .. })
        ));

        let good_url = format!("{base}/good.png");
        let got = store.fetch(&good_url, false, &cancel).await.unwrap();
        assert_eq!(got.as_ref(), b"real-png");

        let path = cache_path_for(store.cache_dir(), Url::parse(&good_url).unwrap().as_str());
        tokio::fs::write(&path, vec![b'X'; 128]).await.unwrap();
        let recovered = store.fetch(&good_url, false, &cancel).await.unwrap();
        assert_eq!(recovered.as_ref(), b"real-png");
    });
}
