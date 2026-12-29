package dev.imhamiddev.sharenet

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.widget.Toast

/** Gets the result of the in-app update install and shows the system confirmation screen when needed. */
class InstallReceiver : BroadcastReceiver() {
    override fun onReceive(c: Context, i: Intent) {
        when (i.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
            PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                @Suppress("DEPRECATION")
                val confirm = i.getParcelableExtra<Intent>(Intent.EXTRA_INTENT)
                confirm?.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                try {
                    if (confirm != null) c.startActivity(confirm)
                } catch (_: RuntimeException) {
                    Toast.makeText(c, "صفحه نصب باز نشد. دوباره امتحان کن", Toast.LENGTH_LONG).show()
                }
            }
            PackageInstaller.STATUS_SUCCESS -> {}
            else -> Toast.makeText(c, "نصب نسخه جدید انجام نشد، دوباره امتحان کن", Toast.LENGTH_LONG).show()
        }
    }
}
