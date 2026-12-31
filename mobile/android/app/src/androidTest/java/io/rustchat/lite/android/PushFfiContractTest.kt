package io.rustchat.lite.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.FfiException
import uniffi.rustchat_lite_ffi.FfiPushDedup
import uniffi.rustchat_lite_ffi.buildLiteDeviceAttachBody
import uniffi.rustchat_lite_ffi.buildLiteDeviceDetachBody
import uniffi.rustchat_lite_ffi.buildPushTargetResolveBody
import uniffi.rustchat_lite_ffi.gatePushTarget
import uniffi.rustchat_lite_ffi.liteDeviceIdForInstall
import uniffi.rustchat_lite_ffi.nativePushProfileSupported
import uniffi.rustchat_lite_ffi.parseResolvedPushTarget
import uniffi.rustchat_lite_ffi.pushDeviceAttachPath
import uniffi.rustchat_lite_ffi.pushTargetResolvePath

// Pure push FFI contract tests referencing only UniFFI entry points and JUnit runner.
@RunWith(AndroidJUnit4::class)
class PushFfiContractTest {
    private val hex32 = "0123456789abcdef0123456789abcdef"

    @Test fun pushContractAndDedupOnMinifiedNativeBindings() {
        val deviceId = liteDeviceIdForInstall("android", hex32)
        assertEquals("android_lite_$hex32:", deviceId)
        val attach = buildLiteDeviceAttachBody(deviceId, "tokA")
        assertTrue(attach.contains("\"client_kind\":\"lite\""))
        assertTrue(attach.contains("\"device_id\":\"$deviceId\""))
        assertEquals("""{"device_id":"$deviceId"}""", buildLiteDeviceDetachBody(deviceId))
        assertEquals("/api/v4/users/sessions/device", pushDeviceAttachPath())
        assertEquals("/api/v4/push-targets/resolve", pushTargetResolvePath())

        assertTrue(nativePushProfileSupported("""{"Version":"10.0.0","NativePushProfile":"true"}""".toByteArray()))
        assertFalse(nativePushProfileSupported("""{"Version":"10.0.0","NativePushProfile":"false"}""".toByteArray()))
        assertFalse(nativePushProfileSupported("bad json".toByteArray()))

        val ref = "AbCdEfGhIjKlMnOpQrStUv"
        val body = buildPushTargetResolveBody(ref)
        assertEquals("""{"target_ref":"$ref"}""", body)
        try {
            buildPushTargetResolveBody("bad ref!")
            fail("expected FfiException")
        } catch (_: FfiException) { }

        val resolved = parseResolvedPushTarget(
            """{"channel_id":"${"c".repeat(26)}","post_id":"${"p".repeat(26)}","team_id":"${"t".repeat(26)}","expires_at_ms":${System.currentTimeMillis() + 60000}}""".toByteArray(),
        )
        assertEquals(26, resolved.channelId.length)
        assertTrue(gatePushTarget(ref, "https://a.test", "https://a.test", "u1", "u1", System.currentTimeMillis(), resolved.expiresAtMs).resolveAfterAuth)
        assertFalse(gatePushTarget(ref, "https://a.test", "https://a.test", "u1", "u1", System.currentTimeMillis() + 120_000, resolved.expiresAtMs).resolveAfterAuth)

        val d = FfiPushDedup()
        try {
            assertTrue(d.markIfNew(ref))
            assertFalse(d.markIfNew(ref))
            d.unmark(ref)
            assertTrue(d.markIfNew(ref))
            d.clear()
            assertTrue(d.markIfNew(ref))
        } finally {
            d.close()
        }
    }
}
