package dev.imhamiddev.sharenet

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/**
 * Lets the PC app turn sharing off on the phone too:
 *   adb shell am broadcast -n dev.imhamiddev.sharenet/.StopReceiver -a dev.imhamiddev.sharenet.STOP
 */
class StopReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action == ProxyService.ACTION_STOP) ProxyService.stop(context)
    }
}
