#[rustfmt::skip]
mod compact_tests {
    use rustchat_lite_core::session::*;
    use rustchat_lite_core::{normalize_mm_id, CoreError};

    const UID_A: &str = "ybndrfg8ejkmcpqxot1uwisza3";
    const UID_B: &str = "11111111111111111111111111";
    const UUID_LOWER: &str = "6f0b8c2d-1111-4222-8333-444455556666";
    const UUID_UPPER: &str = "6F0B8C2D-1111-4222-8333-444455556666";

    fn o(s: &str) -> ServerOrigin { ServerOrigin::parse(s, false).unwrap() }

    #[test]
    fn origin_normalization_and_strict_rejections() {
        for (input, canon) in [
            ("HTTPS://Chat.Example.COM:443/", "https://chat.example.com"), ("https://chat.example.com/", "https://chat.example.com"),
            ("https://Chat.Example.com:8443/", "https://chat.example.com:8443"), ("https://[::1]:443", "https://[::1]"), ("https://[::1]:8443", "https://[::1]:8443"),
        ] {
            let parsed = o(input);
            assert_eq!((parsed.as_str(), format!("{parsed}").as_str()), (canon, canon));
            assert_eq!(o(canon), parsed, "canonical form must be a fixed point");
        }
        for h in ["localhost", "127.0.0.1", "[::1]", "10.0.2.2"] {
            let s = format!("http://{h}:8065");
            assert_eq!(ServerOrigin::parse(&s, true).unwrap().as_str(), s);
            assert!(ServerOrigin::parse(&s, false).is_err(), "insecure http rejected without flag: {s}");
        }
        let long_label = format!("https://{}.com", "a".repeat(64)); let long_host = format!("https://{}.com", "a".repeat(255));
        for bad in [
            "", " https://chat.example.com", "https://chat.example.com ", "https://chat.example.com\n", "https://u:p@chat.example.com",
            "https://chat.example.com?x=1", "https://chat.example.com/#f", "https://chat.example.com/subpath", "https://chat.example.com//",
            "https://chat.example.com:", "https://chat.example.com:0", "https://chat.example.com:65536", "https://chat.example.com:abc",
            "https://chat.example.com:+443", "http://public.example.com", "http://127.0.0.1.evil.com", "ws://chat.example.com",
            "wss://chat.example.com", "ftp://chat.example.com", "file:///tmp/a", "javascript:alert(1)", "https://", "https://.com",
            "https://a..b.com", "https://a.com.", "https://-a.com", "https://a-.com", "https://a_b.com", "https://a|b.com",
            "https://bücher.de", "https://[::1]evil", "https://[::1", "https://[zz]", "https://[1:2:3]", "https://[1::2::3]", "https://chat.example.com\\evil",
            long_label.as_str(), long_host.as_str(),
        ] {
            assert!(ServerOrigin::parse(bad, false).is_err() && ServerOrigin::parse(bad, true).is_err(), "accepted {bad:?}");
        }
        let oversized = format!("https://{}.example.com", "a".repeat(2050));
        assert!(matches!(ServerOrigin::parse(&oversized, false), Err(CoreError::InputTooLarge { .. })));
        assert!(ServerOrigin::parse("http://10.0.2.2:8065", true).is_ok());
        let (a, b) = (o("https://[::1]"), o("https://[0:0:0:0:0:0:0:1]")); assert_eq!(a.as_str(), b.as_str());
        assert_eq!(AccountNamespace::new(&a, UID_A).unwrap().storage_key(), AccountNamespace::new(&b, UID_A).unwrap().storage_key());
        assert_eq!(ServerOrigin::parse("http://[0:0:0:0:0:0:0:1]", true).unwrap().as_str(), "http://[::1]"); assert!(ServerOrigin::parse("http://[0:0:0:0:0:0:0:1]", false).is_err());
        let m = o("https://[::ffff:127.0.0.1]"); assert_eq!(o(m.as_str()).as_str(), m.as_str());
    }

    #[test]
    fn namespace_keys_are_canonical_and_collision_safe() {
        let o1 = o("https://chat.example.com");
        let n_lower = AccountNamespace::new(&o1, UID_A).unwrap();
        assert_eq!(n_lower.storage_key(), AccountNamespace::new(&o1, &UID_A.to_ascii_uppercase()).unwrap().storage_key());
        assert_eq!((n_lower.origin_str(), n_lower.user_id()), ("https://chat.example.com", normalize_mm_id(UID_A).unwrap().as_str()));
        let u1 = AccountNamespace::new(&o1, UUID_LOWER).unwrap();
        assert_eq!(u1.storage_key(), AccountNamespace::new(&o1, UUID_UPPER).unwrap().storage_key());
        assert_eq!(u1.user_id().len(), 26);
        let other_user = AccountNamespace::new(&o1, UID_B).unwrap(); let other_srv = AccountNamespace::new(&o("https://other.example.com"), UID_A).unwrap();
        assert_ne!(n_lower.storage_key(), other_user.storage_key()); assert_ne!(n_lower.storage_key(), other_srv.storage_key());
        assert!(AccountNamespace::new(&o1, "short").is_err() && n_lower.storage_key().contains('|'));
    }

    #[test]
    fn login_races_cancel_and_reauth_clear_prior_account() {
        let mut m = SessionMachine::new();
        let oa = o("https://a.example.com"); let ob = o("https://b.example.com:8443");
        m.restore_verified(&oa, UID_A).unwrap(); let g_before = m.snapshot().generation;
        let a1 = m.begin_login(oa.clone());
        assert!(m.snapshot().phase == SessionPhase::Authenticating && !m.is_generation_current(g_before));
        assert_eq!(m.snapshot().namespace, None, "re-auth must drop prior account cache immediately");
        let a2 = m.begin_login(ob.clone());
        assert_eq!(m.complete_login(a1.attempt_id, UID_A), Err(CoreError::InvalidInput));
        let g_pre_cancel = m.snapshot().generation; assert!(!m.cancel_login(a1.attempt_id) && m.is_generation_current(g_pre_cancel) && m.snapshot().pending_attempt == Some(a2.attempt_id));
        let ns = m.complete_login(a2.attempt_id, &UID_B.to_ascii_uppercase()).unwrap();
        assert_eq!((ns.origin_str(), ns.user_id()), (ob.as_str(), normalize_mm_id(UID_B).unwrap().as_str()));
        assert_eq!(m.snapshot().phase, SessionPhase::Active);
        let g = m.snapshot().generation;
        assert!(m.complete_login(a1.attempt_id, UID_A).is_err() && m.snapshot().generation == g);
        assert!(m.complete_login(a2.attempt_id, UID_B).is_err(), "double completion must fail");
        let a3 = m.begin_login(oa); let g_c = m.snapshot().generation;
        assert!(m.cancel_login(a3.attempt_id) && m.snapshot().phase == SessionPhase::SignedOut && !m.is_generation_current(g_c));
        let before = m.snapshot();
        assert!(m.complete_login(a3.attempt_id, UID_A).is_err()); assert_eq!(m.snapshot(), before);
        let a4 = m.begin_login(ob);
        assert_eq!(m.complete_login(a4.attempt_id, "bad-id"), Err(CoreError::InvalidId));
        assert_eq!(m.snapshot().pending_attempt, Some(a4.attempt_id));
    }

    #[test]
    fn revocation_close_restore_and_offline_online_logout() {
        for code in [1008, 4001, 4002, 4003] { assert!(is_terminal_auth_close(code)); }
        for code in [1000, 1001, 1002, 1006, 1011, 1012, 1013] { assert!(!is_terminal_auth_close(code)); }
        let oa = o("https://a.example.com"); let mut m = SessionMachine::new(); let g0 = m.snapshot().generation;
        m.restore_verified(&oa, UID_A).unwrap();
        assert!(m.snapshot().generation > g0 && m.snapshot().namespace.is_some()); let g_u = m.snapshot().generation;
        let inv = m.on_unauthorized();
        assert!(inv.had_active_session && inv.generation != g_u && !m.is_generation_current(g_u) && m.snapshot().phase == SessionPhase::SignedOut);
        assert!(!m.is_generation_current(g0) && m.is_generation_current(inv.generation));
        assert!(!m.on_unauthorized().had_active_session, "repeated 401 is idempotent");
        for code in [1008, 4001, 4002, 4003] {
            m.restore_verified(&oa, UID_A).unwrap(); assert!(m.on_terminal_close(code).is_some_and(|i| i.had_active_session));
        }
        m.restore_verified(&oa, UID_A).unwrap();
        for code in [1000, 1001, 1012, 1013] { assert_eq!(m.on_terminal_close(code), None); }
        assert_eq!(m.snapshot().phase, SessionPhase::Active); let g_l = m.snapshot().generation;
        let off = m.logout(false);
        assert!(off.local_cleared && off.generation != g_l && !m.is_generation_current(g_l) && !off.server_revocation_confirmed && off.namespace.as_ref().unwrap().user_id() == normalize_mm_id(UID_A).unwrap());
        assert!(m.snapshot().namespace.is_none() && m.snapshot().phase == SessionPhase::SignedOut);
        m.restore_verified(&oa, UID_A).unwrap(); m.on_session_expired(); assert_eq!(m.snapshot().phase, SessionPhase::SignedOut); m.restore_verified(&oa, UID_A).unwrap();
        let on = m.logout(true);
        assert!(on.server_revocation_confirmed && on.local_cleared && on.namespace.is_some());
    }

    #[test]
    fn seeded_random_sequence_preserves_session_invariants() {
        let origins = [o("https://a.example.com"), o("https://b.example.com:8443"), ServerOrigin::parse("http://10.0.2.2:8065", true).unwrap()];
        let uids = [UID_A, UID_B, UUID_LOWER, "invalid"]; let closes = [1000u16, 1001, 1012, 1013, 1008, 4001, 4002, 4003];
        let mut state = 0x9e3779b97f4a7c15u64;
        let mut next_rand = move || { state ^= state << 13; state ^= state >> 7; state ^= state << 17; state };
        let mut m = SessionMachine::new();
        for _ in 0..20_000 {
            let r = next_rand();
            let cur = m.snapshot();
            let id = cur.pending_attempt.unwrap_or(0).wrapping_add([0, 1, u64::MAX][(r % 3) as usize]);
            match (r >> 8) % 8 {
                0 => { m.begin_login(origins[(r >> 16) as usize % 3].clone()); }
                1 => { m.cancel_login(id); }
                2 => {
                    let eligible = cur.phase == SessionPhase::Authenticating && cur.pending_attempt == Some(id);
                    let res = m.complete_login(id, uids[(r >> 16) as usize % 4]);
                    if !eligible { assert!(res.is_err(), "stale attempt {id} completed"); assert_eq!(m.snapshot(), cur); }
                }
                3 => { m.on_unauthorized(); }
                4 => { let _ = m.logout(r & 1 == 1); }
                5 => { let _ = m.restore_verified(&origins[(r >> 16) as usize % 3], uids[(r >> 16) as usize % 4]); }
                6 => { let _ = m.on_terminal_close(closes[(r >> 16) as usize % 8]); }
                _ => { m.on_session_expired(); }
            }
            let s = m.snapshot();
            assert_eq!(s.namespace.is_some(), s.phase == SessionPhase::Active);
            assert_eq!(s.pending_attempt.is_some(), s.phase == SessionPhase::Authenticating);
        }
    }
}
