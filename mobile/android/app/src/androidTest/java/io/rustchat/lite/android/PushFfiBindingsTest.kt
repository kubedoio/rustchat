package io.rustchat.lite.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.*

/** Pure UniFFI symbol/struct checks: runs on both debug and R8-obfuscated release app processes. */
@RunWith(AndroidJUnit4::class)
class PushFfiBindingsTest {
    @Test fun uniFfiPushSymbolsAndStructsWorkAcrossBoundaries() {
        val installHex = "00112233445566778899aabbccddeeff"
        val deviceId = liteDeviceIdForInstall(platform = "android", installIdHex = installHex)
        assertEquals("android_lite_$installHex:", deviceId)

        val token = "push-token-marker-1234567890"
        val attachJson = JSONObject(buildLiteDeviceAttachBody(deviceId = deviceId, token = token))
        assertEquals("lite", attachJson.getString("client_kind"))
        assertEquals(deviceId, attachJson.getString("device_id"))
        assertEquals(token, attachJson.getString("token"))
        assertFalse(attachJson.toString().let { deviceId.contains(token) })

        val detachJson = JSONObject(buildLiteDeviceDetachBody(deviceId = deviceId))
        assertEquals(deviceId, detachJson.getString("device_id"))
        assertEquals(1, detachJson.length())
        assertEquals(pushDeviceAttachPath(), "/api/v4/users/sessions/device")
        assertEquals(pushTargetResolvePath(), "/api/v4/push-targets/resolve")

        val ch = normalizeId(id = "a".repeat(26))
        val team = normalizeId(id = "b".repeat(26))
        val future = System.currentTimeMillis() + 60_000L
        val resolvedJson = "{\"channel_id\":\"$ch\",\"post_id\":\"\",\"team_id\":\"$team\",\"expires_at_ms\":$future}"
        val resolved = parseResolvedPushTarget(bytes = resolvedJson.toByteArray(Charsets.UTF_8))
        assertEquals(ch, resolved.channelId)
        assertEquals("", resolved.postId)
        assertEquals(team, resolved.teamId)
        assertEquals(future, resolved.expiresAtMs)
        assertTrue(parseResolvedPushTarget(bytes = resolvedJson.toByteArray(Charsets.UTF_8)).channelId.isNotBlank())
        assertTrue(runCatching { parseResolvedPushTarget(bytes = ByteArray(20 * 1024)) }.isFailure)

        val resolveBody = JSONObject(buildPushTargetResolveBody(targetRef = "AbC-123_xYz"))
        assertEquals("AbC-123_xYz", resolveBody.getString("target_ref"))
        assertTrue(runCatching { buildPushTargetResolveBody(targetRef = "https://evil.example") }.isFailure)

        val goodDecision = gatePushTarget(
            candidate = "AbC-123_xYz",
            expectedServerOrigin = "https://chat.example.com",
            targetServerOrigin = "https://chat.example.com",
            expectedAccountId = "acct-1",
            targetAccountId = "acct-1",
            nowMs = 1000L,
            expiresAtMs = 5000L,
        )
        assertTrue(goodDecision.resolveAfterAuth)
        assertNull(goodDecision.fallbackReason)
        val expiredDecision = gatePushTarget(
            candidate = "AbC-123_xYz",
            expectedServerOrigin = "https://chat.example.com",
            targetServerOrigin = "https://chat.example.com",
            expectedAccountId = "acct-1",
            targetAccountId = "acct-1",
            nowMs = 5000L,
            expiresAtMs = 5000L,
        )
        assertFalse(expiredDecision.resolveAfterAuth)
        assertEquals(FfiPushFallbackReason.EXPIRED, expiredDecision.fallbackReason)

        val cfgTrue = "{\"Version\":\"9.5.0\",\"NativePushProfile\":\"true\"}".toByteArray(Charsets.UTF_8)
        val cfgMissing = "{\"Version\":\"9.5.0\"}".toByteArray(Charsets.UTF_8)
        assertTrue(nativePushProfileSupported(configBytes = cfgTrue))
        assertFalse(nativePushProfileSupported(configBytes = cfgMissing))

        val dedup = FfiPushDedup()
        try {
            assertTrue(dedup.markIfNew(targetRef = "DedupTarget_1"))
            assertFalse(dedup.markIfNew(targetRef = "DedupTarget_1"))
            dedup.unmark(targetRef = "DedupTarget_1")
            assertTrue(dedup.markIfNew(targetRef = "DedupTarget_1"))
            dedup.clear()
            assertTrue(dedup.markIfNew(targetRef = "DedupTarget_1"))
        } finally {
            dedup.close()
        }
    }
}
