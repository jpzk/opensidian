// SPDX-License-Identifier: GPL-3.0-or-later
package com.madewithtea.opensidian

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.IBinder

// #819: the system print screen asks this app for the pages, also after a change of printer or paper. About a minute
// after the print screen covers the app Android freezes it, and the print screen then waits for ever. A foreground
// service keeps the app running for as long as the print screen is open; it does no work of its own.
class PrintHold : Service() {
  override fun onBind(i: Intent?): IBinder? = null

  override fun onStartCommand(i: Intent?, flags: Int, id: Int): Int {
    (getSystemService(NOTIFICATION_SERVICE) as NotificationManager)
      .createNotificationChannel(NotificationChannel(CHANNEL, "PDF", NotificationManager.IMPORTANCE_LOW))
    val n = Notification.Builder(this, CHANNEL).setSmallIcon(android.R.drawable.ic_menu_save)
      .setContentTitle(getString(R.string.app_name)).setContentText((i?.getStringExtra(TITLE) ?: "") + ".pdf").build()
    startForeground(1, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
    return START_NOT_STICKY
  }

  // Android 15+: the system's time limit for this kind of service; it must stop, or the app is killed
  override fun onTimeout(startId: Int, fgsType: Int) { stopSelf() }

  companion object {
    private const val CHANNEL = "pdf"
    private const val TITLE = "title"
    fun start(c: Context, title: String) {
      // refused = the export still works, only without the protection
      try { c.startForegroundService(Intent(c, PrintHold::class.java).putExtra(TITLE, title)) }
      catch (e: IllegalStateException) { android.util.Log.w("opensidian", "print hold refused: $e") }
    }
    fun stop(c: Context) { c.stopService(Intent(c, PrintHold::class.java)) }
  }
}
