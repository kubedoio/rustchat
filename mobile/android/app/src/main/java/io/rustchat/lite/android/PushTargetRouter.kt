package io.rustchat.lite.android

import uniffi.rustchat_lite_ffi.ChannelRecord
import uniffi.rustchat_lite_ffi.FfiPushDedup
import uniffi.rustchat_lite_ffi.buildPushTargetResolveBody
import uniffi.rustchat_lite_ffi.gatePushTarget
import uniffi.rustchat_lite_ffi.normalizeId
import uniffi.rustchat_lite_ffi.parseChannel
import uniffi.rustchat_lite_ffi.parseResolvedPushTarget
import uniffi.rustchat_lite_ffi.pushTargetResolvePath

internal const val PUSH_FALLBACK_BANNER = "Notification unavailable — showing channels"

internal sealed class PushRouteResult {
    data object Ignored : PushRouteResult()
    data class Fallback(val banner: String?) : PushRouteResult()
    data class Opened(val channel: ChannelRecord, val postId: String?, val teamId: String) : PushRouteResult()
}

// Blocking; call on an IO dispatcher. Target refs are non-authorizing and never logged or persisted.
internal class PushTargetRouter(
    private val transport: PushHttpTransport,
    private val sessionProvider: () -> StoredSession?,
    private val workspaceContext: () -> Pair<String, String>?,
    private val dedup: FfiPushDedup,
    private val clock: () -> Long = { System.currentTimeMillis() },
    private val onOpenChannel: (ChannelRecord) -> Unit,
    private val onOpenThread: (rootOrPostId: String, teamId: String) -> Unit,
    private val onFallback: (banner: String?) -> Unit,
) {
    fun route(ref: String?, channels: List<ChannelRecord>) {
        when (val result = routeResult(ref, channels)) {
            is PushRouteResult.Ignored -> Unit
            is PushRouteResult.Fallback -> onFallback(result.banner)
            is PushRouteResult.Opened -> {
                onOpenChannel(result.channel)
                result.postId?.let { onOpenThread(it, result.teamId) }
            }
        }
    }

    fun routeResult(ref: String?, channels: List<ChannelRecord>): PushRouteResult {
        if (ref.isNullOrBlank()) return PushRouteResult.Fallback(null)
        val body = try { buildPushTargetResolveBody(ref) } catch (_: Exception) {
            return PushRouteResult.Fallback(PUSH_FALLBACK_BANNER)
        }
        // Check session/workspace identity before claiming a dedup slot so an unauthenticated tap
        // does not consume the ref for a later valid session.
        val ctx = workspaceContext()
        val session = sessionProvider()
        if (ctx == null || session == null || session.origin != ctx.first || session.userId != ctx.second) {
            return PushRouteResult.Fallback(PUSH_FALLBACK_BANNER)
        }
        if (!dedup.markIfNew(ref)) return PushRouteResult.Ignored

        val resolved = try {
            transport.execute("POST", session.origin, pushTargetResolvePath(), session.token, body, 64 * 1024)
        } catch (_: Exception) {
            return failAfterMark(ref)
        }
        if (!isPushHttpSuccess(resolved)) return failAfterMark(ref)
        val target = try { parseResolvedPushTarget(resolved.body) } catch (_: Exception) {
            return failAfterMark(ref)
        }
        val decision = gatePushTarget(
            ref, ctx.first, session.origin, ctx.second, session.userId,
            clock(), target.expiresAtMs,
        )
        if (!decision.resolveAfterAuth) return failAfterMark(ref)
        if (!isSameSession(session, ctx, sessionProvider(), workspaceContext())) {
            dedup.unmark(targetRef = ref)
            return PushRouteResult.Ignored
        }

        var channel = channels.firstOrNull { matchesChannelId(it.id, target.channelId) }
        if (channel == null) {
            channel = fetchChannelById(session, target.channelId)
            if (channel == null) return failAfterMark(ref)
            if (!isSameSession(session, ctx, sessionProvider(), workspaceContext())) {
                dedup.unmark(targetRef = ref)
                return PushRouteResult.Ignored
            }
        }
        return PushRouteResult.Opened(channel, target.postId.ifBlank { null }, channel.teamId.ifBlank { target.teamId })
    }

    private fun matchesChannelId(candidate: String, expected: String): Boolean =
        candidate == expected || runCatching { normalizeId(candidate) }.getOrNull() == expected

    private fun fetchChannelById(session: StoredSession, channelId: String): ChannelRecord? {
        val res = try {
            transport.execute("GET", session.origin, "/api/v4/channels/$channelId", session.token, null, 256 * 1024)
        } catch (_: Exception) {
            return null
        }
        if (!isPushHttpSuccess(res)) return null
        val parsed = try { parseChannel(res.body) } catch (_: Exception) { return null }
        return if (matchesChannelId(parsed.id, channelId)) parsed else null
    }

    private fun isSameSession(expected: StoredSession, expectedCtx: Pair<String, String>, after: StoredSession?, afterCtx: Pair<String, String>?): Boolean =
        after != null && after.origin == expected.origin && after.userId == expected.userId &&
            after.token == expected.token && afterCtx == expectedCtx

    private fun failAfterMark(ref: String, banner: String? = PUSH_FALLBACK_BANNER): PushRouteResult {
        dedup.unmark(targetRef = ref)
        return PushRouteResult.Fallback(banner)
    }
}
