package io.rustchat.lite.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import java.net.ServerSocket
import java.util.concurrent.TimeUnit
import mockwebserver3.MockResponse
import mockwebserver3.MockWebServer
import org.json.JSONObject
import org.junit.After
import org.junit.Assert.*
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.rustchat_lite_ffi.ChannelRecord
import uniffi.rustchat_lite_ffi.FfiPushDedup
import uniffi.rustchat_lite_ffi.normalizeId

@RunWith(AndroidJUnit4::class)
class PushTargetRouterTest {
    private val servers = mutableListOf<MockWebServer>()
    private val dedups = mutableListOf<FfiPushDedup>()
    private val channelId = normalizeId("c".repeat(26))
    private val postId = normalizeId("p".repeat(26))
    private val teamId = normalizeId("t".repeat(26))
    private val channel = ChannelRecord(channelId, teamId, "O", "General", "town-square", "", "", 0L)

    @After fun tearDown() {
        for (s in servers) runCatching { s.close() }
        servers.clear()
        for (d in dedups) runCatching { d.close() }
        dedups.clear()
    }

    private fun newServer(): MockWebServer = MockWebServer().also { it.start(); servers.add(it) }
    private fun origin(s: MockWebServer) = s.url("/").toString().trimEnd('/')
    private fun dedup() = FfiPushDedup().also { dedups.add(it) }
    private fun okResponse(body: String) = MockResponse.Builder().code(200).body(body).build()

    private fun resolvedBody(post: String = "", expiresAtMs: Long = System.currentTimeMillis() + 600_000) =
        """{"channel_id":"$channelId","post_id":"$post","team_id":"$teamId","expires_at_ms":$expiresAtMs}"""

    private class Harness(
        val router: PushTargetRouter,
        val openedChannels: MutableList<ChannelRecord>,
        val openedThreads: MutableList<Pair<String, String>>,
        val fallbacks: MutableList<String?>,
    )

    private fun harness(
        transport: PushHttpTransport = StrictPushHttpTransport(allowInsecureLocal = true),
        sessionProvider: () -> StoredSession?,
        workspaceProvider: () -> Pair<String, String>?,
        dedup: FfiPushDedup = dedup(),
        clock: () -> Long = { System.currentTimeMillis() },
    ): Harness {
        val openedChannels = mutableListOf<ChannelRecord>()
        val openedThreads = mutableListOf<Pair<String, String>>()
        val fallbacks = mutableListOf<String?>()
        val router = PushTargetRouter(
            transport = transport, sessionProvider = sessionProvider, workspaceContext = workspaceProvider,
            dedup = dedup, clock = clock,
            onOpenChannel = { openedChannels.add(it) },
            onOpenThread = { root, team -> openedThreads.add(Pair(root, team)) },
            onFallback = { fallbacks.add(it) },
        )
        return Harness(router, openedChannels, openedThreads, fallbacks)
    }

    @Test
    fun nullOrBlankRefFallsBackWithoutNetwork() {
        val s = newServer()
        val sess = StoredSession("k", origin(s), "u1", "tokA")
        val h = harness(sessionProvider = { sess }, workspaceProvider = { Pair(origin(s), "u1") })
        h.router.route(null, listOf(channel))
        h.router.route("  ", listOf(channel))
        assertEquals(2, h.fallbacks.size)
        assertTrue(h.openedChannels.isEmpty())
        assertEquals(0, s.requestCount)
    }

    @Test
    fun malformedRefRejectedLocallyWithZeroHttpCalls() {
        val s = newServer()
        val sess = StoredSession("k", origin(s), "u1", "tokA")
        val h = harness(sessionProvider = { sess }, workspaceProvider = { Pair(origin(s), "u1") })
        for (bad in listOf("https://evil.example/path", "ref with space", "bad!ref", "x".repeat(129))) {
            h.router.route(bad, listOf(channel))
        }
        assertEquals(4, h.fallbacks.size)
        assertTrue(h.openedChannels.isEmpty())
        assertEquals(0, s.requestCount)
    }

    @Test
    fun resolveHttpErrorsAndNetworkFailureFallbackToChannelList() {
        val s = newServer()
        val sess = StoredSession("k", origin(s), "u1", "tokA")
        val h = harness(sessionProvider = { sess }, workspaceProvider = { Pair(origin(s), "u1") })
        for ((i, code) in listOf(404, 403, 500).withIndex()) {
            s.enqueue(MockResponse.Builder().code(code).body("nope").build())
            h.router.route("refHttpError$i", listOf(channel))
        }
        assertEquals(3, h.fallbacks.size)
        assertTrue(h.fallbacks.all { it == PUSH_FALLBACK_BANNER })
        assertTrue(h.openedChannels.isEmpty())
        assertEquals(3, s.requestCount)

        val closedOrigin = ServerSocket(0).use { "http://127.0.0.1:${it.localPort}" }
        val badSess = StoredSession("k", closedOrigin, "u1", "tokA")
        val hn = harness(sessionProvider = { badSess }, workspaceProvider = { Pair(closedOrigin, "u1") })
        hn.router.route("refNetworkFail123", listOf(channel))
        assertEquals(1, hn.fallbacks.size)
        assertTrue(hn.openedChannels.isEmpty())

        val redirectTarget = newServer()
        val redirectSrv = newServer()
        redirectSrv.enqueue(
            MockResponse.Builder().code(302).setHeader("Location", "${origin(redirectTarget)}/r").body("r").build(),
        )
        val hr = harness(
            sessionProvider = { StoredSession("k", origin(redirectSrv), "u1", "tokA") },
            workspaceProvider = { Pair(origin(redirectSrv), "u1") },
        )
        hr.router.route("refRedirect123456", listOf(channel))
        assertEquals(1, hr.fallbacks.size)
        assertEquals(0, redirectTarget.requestCount)
    }

    @Test
    fun expiredTargetFallsBackViaGatePushTarget() {
        val s = newServer()
        val now = 1_800_000_000_000L
        val sess = StoredSession("k", origin(s), "u1", "tokA")
        val h = harness(sessionProvider = { sess }, workspaceProvider = { Pair(origin(s), "u1") }, clock = { now })
        s.enqueue(okResponse(resolvedBody(expiresAtMs = now - 1)))
        s.enqueue(okResponse(resolvedBody(expiresAtMs = now)))
        h.router.route("expiredRefOne123456", listOf(channel))
        h.router.route("expiredRefTwo123456", listOf(channel))
        assertEquals(2, h.fallbacks.size)
        assertTrue(h.openedChannels.isEmpty())
        assertEquals(2, s.requestCount)
    }

    @Test
    fun validTargetOpensExactChannelAndThreadAndVerifiesRequestWire() {
        val s = newServer()
        val sess = StoredSession("k", origin(s), "u1", "tokA")
        val h = harness(sessionProvider = { sess }, workspaceProvider = { Pair(origin(s), "u1") })

        s.enqueue(okResponse(resolvedBody(post = "")))
        h.router.route("validChannelRef12345", listOf(channel))
        assertEquals(listOf(channel), h.openedChannels)
        assertTrue(h.openedThreads.isEmpty())
        assertTrue(h.fallbacks.isEmpty())

        val req = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("POST", req.method)
        assertEquals("/api/v4/push-targets/resolve", req.url.encodedPath)
        assertEquals("Bearer tokA", req.headers["Authorization"])
        assertEquals("validChannelRef12345", JSONObject(req.body?.utf8().orEmpty()).getString("target_ref"))

        s.enqueue(okResponse(resolvedBody(post = postId)))
        h.router.route("validPostRef123456789", listOf(channel))
        assertEquals(2, h.openedChannels.size)
        assertEquals(listOf(Pair(postId, teamId)), h.openedThreads)

        val otherCh = normalizeId("d".repeat(26))
        s.enqueue(
            okResponse(
                """{"channel_id":"$otherCh","post_id":"","team_id":"$teamId","expires_at_ms":${System.currentTimeMillis() + 60_000}}""",
            ),
        )
        h.router.route("missingChannelRef1234", listOf(channel))
        assertEquals(2, h.openedChannels.size)
        assertEquals(1, h.fallbacks.size)
    }

    @Test
    fun duplicateTargetRefIgnoredOnSecondDelivery() {
        val s = newServer()
        val sess = StoredSession("k", origin(s), "u1", "tokA")
        val h = harness(sessionProvider = { sess }, workspaceProvider = { Pair(origin(s), "u1") })
        s.enqueue(okResponse(resolvedBody(post = postId)))
        h.router.route("duplicateRef1234567890", listOf(channel))
        h.router.route("duplicateRef1234567890", listOf(channel))
        assertEquals(1, h.openedChannels.size)
        assertEquals(1, h.openedThreads.size)
        assertTrue(h.fallbacks.isEmpty())
        assertEquals(1, s.requestCount)
    }

    @Test
    fun sessionOrWorkspaceMismatchBlocksBeforeNetworkAndDropsMidFlightChanges() {
        val s = newServer()
        val sessA = StoredSession("k", origin(s), "u1", "tokA")
        val otherUserSess = StoredSession("k2", origin(s), "u2", "tokB")
        val h1 = harness(sessionProvider = { otherUserSess }, workspaceProvider = { Pair(origin(s), "u1") })
        h1.router.route("mismatchRef123456789", listOf(channel))
        assertEquals(1, h1.fallbacks.size)
        assertEquals(0, s.requestCount)

        var currentSession = sessA
        var currentWorkspace: Pair<String, String>? = Pair(origin(s), "u1")
        val base = StrictPushHttpTransport(allowInsecureLocal = true)
        val swappingTransport = object : PushHttpTransport {
            override fun execute(method: String, origin: String, path: String, bearerToken: String?, body: String?, maxBytes: Int): HttpResult {
                val res = base.execute(method, origin, path, bearerToken, body, maxBytes)
                currentSession = otherUserSess
                currentWorkspace = Pair(origin(s), "u2")
                return res
            }
        }
        s.enqueue(okResponse(resolvedBody(post = postId)))
        val h2 = harness(transport = swappingTransport, sessionProvider = { currentSession }, workspaceProvider = { currentWorkspace })
        h2.router.route("swapMidRequestRef123456", listOf(channel))
        assertTrue(h2.openedChannels.isEmpty())
        assertTrue(h2.openedThreads.isEmpty())
    }

    @Test
    fun m1Transient503UnmarksSoSecondTapResolvesAndOpens() {
        val s = newServer()
        val sess = StoredSession("k", origin(s), "u1", "tokA")
        val h = harness(sessionProvider = { sess }, workspaceProvider = { Pair(origin(s), "u1") })
        s.enqueue(MockResponse.Builder().code(503).body("busy").build())
        s.enqueue(okResponse(resolvedBody(post = postId)))
        h.router.route("transientRef123456789", listOf(channel))
        assertEquals(1, h.fallbacks.size)
        assertTrue(h.openedChannels.isEmpty())
        h.router.route("transientRef123456789", listOf(channel))
        assertEquals(listOf(channel), h.openedChannels)
        assertEquals(2, s.requestCount) // resolve POST called twice
    }

    @Test
    fun m1MidFlightSessionSwapUnmarksAllowingRetry() {
        val s = newServer()
        val sessA = StoredSession("k", origin(s), "u1", "tokA")
        val sessB = StoredSession("k2", origin(s), "u2", "tokB")
        var currentSession: StoredSession = sessA
        var currentWorkspace: Pair<String, String>? = Pair(origin(s), "u1")
        var swapNext = true
        val base = StrictPushHttpTransport(allowInsecureLocal = true)
        val t = object : PushHttpTransport {
            override fun execute(method: String, origin: String, path: String, bearerToken: String?, body: String?, maxBytes: Int): HttpResult {
                val r = base.execute(method, origin, path, bearerToken, body, maxBytes)
                if (swapNext && method == "POST") {
                    swapNext = false
                    currentSession = sessB
                    currentWorkspace = Pair(origin(s), "u2")
                }
                return r
            }
        }
        val h = harness(transport = t, sessionProvider = { currentSession }, workspaceProvider = { currentWorkspace })
        s.enqueue(okResponse(resolvedBody(post = postId)))
        h.router.route("swapRetryRef123456789", listOf(channel))
        assertTrue(h.openedChannels.isEmpty())
        currentSession = sessA; currentWorkspace = Pair(origin(s), "u1")
        s.enqueue(okResponse(resolvedBody(post = postId)))
        h.router.route("swapRetryRef123456789", listOf(channel))
        assertEquals(listOf(channel), h.openedChannels)
        assertEquals(2, s.requestCount)
    }

    @Test
    fun m1NullOrMismatchedSessionDoesNotConsumeDedupSlot() {
        val s = newServer()
        val sessA = StoredSession("k", origin(s), "u1", "tokA")
        var currentSession: StoredSession? = null
        val h = harness(sessionProvider = { currentSession }, workspaceProvider = { if (currentSession == null) null else Pair(origin(s), "u1") })
        h.router.route("unauthTapRef1234567890", listOf(channel))
        assertEquals(1, h.fallbacks.size)
        assertEquals(0, s.requestCount)
        currentSession = sessA
        s.enqueue(okResponse(resolvedBody(post = "")))
        h.router.route("unauthTapRef1234567890", listOf(channel))
        assertEquals(listOf(channel), h.openedChannels)
        assertEquals(1, s.requestCount)

        // Mismatched workspace context also leaves slot untouched.
        currentSession = StoredSession("k2", origin(s), "u2", "tokB")
        val countBeforeMismatch = s.requestCount
        h.router.route("mismatchSlotRef1234567", listOf(channel))
        assertEquals(countBeforeMismatch, s.requestCount)
        currentSession = sessA
        s.enqueue(okResponse(resolvedBody(post = "")))
        h.router.route("mismatchSlotRef1234567", listOf(channel))
        assertEquals(2, h.openedChannels.size)
        assertEquals(2, s.requestCount)
    }

    @Test
    fun m1SuccessfulNavigationKeepsRefMarkedAcrossThirdTapWithoutExtraHttp() {
        val s = newServer()
        val sess = StoredSession("k", origin(s), "u1", "tokA")
        val h = harness(sessionProvider = { sess }, workspaceProvider = { Pair(origin(s), "u1") })
        s.enqueue(okResponse(resolvedBody(post = postId)))
        h.router.route("keepMarkedRef123456789", listOf(channel))
        h.router.route("keepMarkedRef123456789", listOf(channel))
        h.router.route("keepMarkedRef123456789", listOf(channel))
        assertEquals(1, h.openedChannels.size)
        assertEquals(1, h.openedThreads.size)
        assertTrue(h.fallbacks.isEmpty())
        assertEquals(1, s.requestCount)
    }

    @Test
    fun m1ExpiryGateAndParseFailureAlsoUnmarkForRetry() {
        val s = newServer()
        val sess = StoredSession("k", origin(s), "u1", "tokA")
        val h = harness(sessionProvider = { sess }, workspaceProvider = { Pair(origin(s), "u1") })
        s.enqueue(okResponse(resolvedBody(expiresAtMs = System.currentTimeMillis() - 10_000)))
        h.router.route("expiredRetryRef1234567", listOf(channel))
        s.enqueue(okResponse(resolvedBody(post = "")))
        h.router.route("expiredRetryRef1234567", listOf(channel))
        assertEquals(listOf(channel), h.openedChannels)

        s.enqueue(okResponse("not-json"))
        h.router.route("badJsonRetryRef1234567", listOf(channel))
        s.enqueue(okResponse(resolvedBody(post = "")))
        h.router.route("badJsonRetryRef1234567", listOf(channel))
        assertEquals(2, h.openedChannels.size)
    }

    private fun channelJsonString(idValue: String = channelId) =
        JSONObject().put("id", idValue).put("team_id", teamId).put("type", "O").put("display_name", "Fetched Channel")
            .put("name", "town-square").put("header", "").put("purpose", "").put("last_post_at", 1L).toString()

    @Test
    fun l1MissingChannelFetchedByIdOpenedAndFailureUnmarksForRetry() {
        val s = newServer()
        val sess = StoredSession("k", origin(s), "u1", "tokA")
        val h = harness(sessionProvider = { sess }, workspaceProvider = { Pair(origin(s), "u1") })

        s.enqueue(okResponse(resolvedBody(post = postId)))
        s.enqueue(okResponse(channelJsonString()))
        h.router.route("fetchChOkRef1234567890", emptyList())
        assertEquals(1, h.openedChannels.size)
        assertEquals(channelId, h.openedChannels.first().id)
        assertEquals(listOf(Pair(postId, teamId)), h.openedThreads)
        assertTrue(h.fallbacks.isEmpty())
        val chReq = s.takeRequest(2, TimeUnit.SECONDS)!! // resolve POST
        assertEquals("POST", chReq.method)
        val getReq = s.takeRequest(2, TimeUnit.SECONDS)!!
        assertEquals("GET", getReq.method)
        assertEquals("/api/v4/channels/$channelId", getReq.url.encodedPath)
        assertEquals("Bearer tokA", getReq.headers["Authorization"])

        // 403 fetch -> fallback and unmark; subsequent tap retries and succeeds.
        s.enqueue(okResponse(resolvedBody(post = "")))
        s.enqueue(MockResponse.Builder().code(403).body("forbidden").build())
        h.router.route("fetchCh403Ref123456789", emptyList())
        assertEquals(1, h.fallbacks.size)
        assertEquals(1, h.openedChannels.size)
        s.enqueue(okResponse(resolvedBody(post = "")))
        s.enqueue(okResponse(channelJsonString()))
        h.router.route("fetchCh403Ref123456789", emptyList())
        assertEquals(2, h.openedChannels.size)
        assertEquals(1, h.fallbacks.size)

        // ID mismatch -> fallback and never open wrong channel.
        s.enqueue(okResponse(resolvedBody(post = "")))
        s.enqueue(okResponse(channelJsonString(idValue = normalizeId("e".repeat(26)))))
        h.router.route("fetchMismatchRef123456", emptyList())
        assertEquals(2, h.fallbacks.size)
        assertEquals(2, h.openedChannels.size)
    }

    @Test
    fun nitResolve200WithXmmCompatUnsupportedUnmarksAndFallsBack() {
        val s = newServer()
        val sess = StoredSession("k", origin(s), "u1", "tokA")
        val h = harness(sessionProvider = { sess }, workspaceProvider = { Pair(origin(s), "u1") })
        s.enqueue(MockResponse.Builder().code(200).setHeader("x-mm-compat", "unsupported").body(resolvedBody(post = postId)).build())
        h.router.route("unsupported200Ref12345", listOf(channel))
        assertEquals(1, h.fallbacks.size)
        assertTrue(h.openedChannels.isEmpty())
        s.enqueue(okResponse(resolvedBody(post = "")))
        h.router.route("unsupported200Ref12345", listOf(channel))
        assertEquals(1, h.openedChannels.size)
        assertEquals(2, s.requestCount)
    }
}
