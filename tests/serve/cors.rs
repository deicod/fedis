use super::*;

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn client_cors() {
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, _, _]) = local_accounts().await;
    let request = |method: &str, path: &str, headers: &str| {
        let mut socket = TcpStream::connect(HTTP).unwrap();
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        write!(
            socket,
            "{method} {path} HTTP/1.1\r\nHost: one.test\r\n{headers}Connection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        response
            .split_once("\r\n\r\n")
            .unwrap()
            .0
            .to_ascii_lowercase()
    };
    let origin = "Origin: https://elk.test\r\n";
    let allowed = "access-control-allow-origin: https://elk.test";
    let verify = "/api/v1/accounts/verify_credentials";
    let preflight = |path, method, headers| {
        request(
            "OPTIONS",
            path,
            &format!(
                "{origin}Access-Control-Request-Method: {method}\r\nAccess-Control-Request-Headers: {headers}\r\n"
            ),
        )
    };
    let disabled = preflight(verify, "GET", "Authorization");
    assert!(disabled.starts_with("http/1.1 405"));
    assert!(!disabled.contains("access-control-allow-"));
    drop(server);
    let _server = wait_for_server(configured(
        &cluster.address(5432),
        "one.test",
        "serve",
        &[("FEDIS_ELK_ORIGIN", "https://elk.test")],
    ));
    for (path, method) in [
        (verify, "GET"),
        ("/api/v1/statuses", "POST"),
        ("/api/v1/statuses/1", "PUT"),
        ("/api/v1/statuses/1", "DELETE"),
        ("/oauth/userinfo", "POST"),
    ] {
        let reply = preflight(path, method, "authorization, Content-Type, IDEMPOTENCY-KEY");
        assert!(reply.starts_with("http/1.1 204"), "{reply}");
        assert!(reply.contains(allowed));
        assert!(reply.contains(&format!(
            "access-control-allow-methods: {}",
            method.to_ascii_lowercase()
        )));
        assert!(reply.contains(
            "access-control-allow-headers: authorization, content-type, idempotency-key"
        ));
        assert!(!reply.contains("allow-credentials"));
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.posts")
            .fetch_one(&mut admin)
            .await
            .unwrap(),
        0
    );
    for reply in [
        preflight(verify, "POST", "authorization"),
        preflight(verify, "GET", "authorization, X-Other"),
        preflight("/api/v1/statuses", "GET", "Authorization"),
        request(
            "OPTIONS",
            verify,
            "Origin: https://elk.test.bad\r\nAccess-Control-Request-Method: GET\r\n",
        ),
        request("GET", verify, "Origin: null\r\n"),
        request("GET", verify, &origin.repeat(2)),
    ] {
        assert!(!reply.contains("access-control-allow-"), "{reply}");
    }
    for path in [
        "/session",
        "/logout",
        "/oauth/authorize",
        "/oauth/consent/test",
        "/api/v1/admin/reports",
        "/api/v1/admin/reports/1",
        "/admin/appointment",
        "/appeals",
        "/ready",
        "/nodeinfo/2.1",
    ] {
        assert!(!request("GET", path, origin).contains("access-control-allow-"));
        assert!(!preflight(path, "POST", "Content-Type").contains("access-control-allow-"));
    }
    for headers in ["", origin] {
        let reply = request("GET", "/api/v2/instance", headers);
        assert!(reply.starts_with("http/1.1 200"));
        assert!(reply.contains("vary: user-agent") && reply.contains("vary: origin"));
        assert_eq!(reply.contains(allowed), headers == origin);
    }
    let probe = request("GET", "/nodeinfo/2.0", origin);
    assert!(probe.starts_with("http/1.1 404") && probe.contains(allowed));
    assert!(!request("GET", "/nodeinfo/2.0", "Origin: null\r\n").contains(allowed));
    grant(&mut admin, alice, 1, "read").await;
    grant(&mut admin, alice, 2, "write").await;
    let read = format!("{origin}Authorization: Bearer {:064x}\r\n", 1);
    let write = format!(
        "{origin}Authorization: Bearer {:064x}\r\nIdempotency-Key: browser\r\n",
        2
    );
    let publish = || {
        let response = post_with_headers(
            "/api/v1/statuses",
            "application/json",
            r#"{"status":"browser","visibility":"public"}"#,
            &write,
        );
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(
            headers.starts_with("HTTP/1.1 200") && headers.to_ascii_lowercase().contains(allowed)
        );
        serde_json::from_str::<serde_json::Value>(body).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(publish(), publish());
    let home = request("GET", "/api/v1/timelines/home?limit=1", &read);
    assert!(home.starts_with("http/1.1 200") && home.contains("link: <https://one.test/"));
    assert!(home.contains(allowed) && home.contains("access-control-expose-headers: link"));

    assert!(request("GET", verify, &read).starts_with("http/1.1 200"));
    sqlx::query("SELECT fedis.revoke_app_token(client_id, token_digest) FROM fedis.oauth_applications CROSS JOIN fedis.user_tokens")
        .execute(&mut admin).await.unwrap();
    let reply = request("GET", verify, &read);
    assert!(reply.starts_with("http/1.1 401"));
    assert!(reply.contains(allowed) && reply.contains("access-control-expose-headers: link"));
    assert!(!reply.contains("allow-credentials"));
}
