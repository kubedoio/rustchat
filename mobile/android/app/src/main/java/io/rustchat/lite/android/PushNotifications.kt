package io.rustchat.lite.android

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat

internal const val PUSH_CHANNEL_ID = "rustchat_generic"
internal const val PUSH_TARGET_EXTRA = "target_ref"
internal const val GENERIC_NOTIFICATION_TITLE = "RustChat"
internal const val GENERIC_NOTIFICATION_BODY = "New RustChat activity"

internal data class GenericNotificationModel(val title: String, val body: String, val targetRef: String?)

// Never reads RemoteMessage.notification or body/title/sender_name — payload strings are never rendered.
internal fun buildGenericNotificationModel(data: Map<String, String>): GenericNotificationModel {
    val ref = data["target_ref"]?.takeIf { it.isNotBlank() && it.length <= 128 }
    return GenericNotificationModel(GENERIC_NOTIFICATION_TITLE, GENERIC_NOTIFICATION_BODY, ref)
}

internal fun ensurePushNotificationChannel(context: Context) {
    val manager = context.getSystemService(NotificationManager::class.java) ?: return
    val existing = manager.getNotificationChannel(PUSH_CHANNEL_ID)
    if (existing == null) {
        manager.createNotificationChannel(
            NotificationChannel(PUSH_CHANNEL_ID, "Notifications", NotificationManager.IMPORTANCE_DEFAULT).apply {
                description = "Generic RustChat activity alerts"
            },
        )
    }
}

internal fun buildGenericNotification(context: Context, model: GenericNotificationModel): Notification {
    ensurePushNotificationChannel(context)
    val intent = Intent(context, MainActivity::class.java).apply {
        action = Intent.ACTION_VIEW
        if (model.targetRef != null) putExtra(PUSH_TARGET_EXTRA, model.targetRef)
    }
    val requestCode = model.targetRef?.hashCode() ?: 0
    val pending = PendingIntent.getActivity(
        context, requestCode, intent,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
    )
    return NotificationCompat.Builder(context, PUSH_CHANNEL_ID)
        .setSmallIcon(R.drawable.ic_notification)
        .setContentTitle(model.title)
        .setContentText(model.body)
        .setContentIntent(pending)
        .setAutoCancel(true)
        .setPriority(NotificationCompat.PRIORITY_DEFAULT)
        .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
        .build()
}

internal fun canPostNotifications(context: Context): Boolean {
    if (!NotificationManagerCompat.from(context).areNotificationsEnabled()) return false
    return Build.VERSION.SDK_INT < 33 ||
        ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED
}

internal fun postGenericNotification(context: Context, data: Map<String, String>): Boolean {
    if (!canPostNotifications(context)) return false
    val model = buildGenericNotificationModel(data)
    return try {
        NotificationManagerCompat.from(context).notify(model.targetRef?.hashCode() ?: 0, buildGenericNotification(context, model))
        true
    } catch (_: SecurityException) {
        false
    }
}
