package io.rustchat.lite.android

import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage

class LiteFirebaseMessagingService : FirebaseMessagingService() {
    // FirebaseMessagingService invokes onNewToken on an FCM background thread (never main).
    // Run synchronously so service onDestroy/rebind cannot cancel an in-flight token registration.
    override fun onNewToken(token: String) {
        super.onNewToken(token)
        try {
            LitePushRuntime.get(applicationContext).onNewToken(token)
        } catch (_: Throwable) {
        }
    }

    override fun onMessageReceived(message: RemoteMessage) {
        super.onMessageReceived(message)
        // message.data only; never read notification body/title or sender fields.
        runCatching { postGenericNotification(applicationContext, message.data) }
    }
}
