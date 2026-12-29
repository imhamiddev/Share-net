package dev.imhamiddev.sharenet

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageInstaller
import android.os.Build
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.io.InputStream

/** Enforce the limit during the read, including for chunked responses. */
internal fun InputStream.readTextLimited(limit: Int): String = bufferedReader().use { input ->
    val result = StringBuilder()
    val buf = CharArray(4096)
    while (true) {
        val n = input.read(buf)
        if (n < 0) break
        require(result.length + n <= limit)
        result.append(buf, 0, n)
    }
    result.toString()
}

data class UpdateInfo(val version: String, val apkUrl: String, val digest: String)

object UpdateChecker {
    private const val REPO = "imhamiddev/Share-net"

    private const val APK = "ShareNet-Android.apk"
    private const val MAX_SIZE = 64L * 1024 * 1024
    private val sha256 = Regex("sha256:[0-9a-f]{64}")

    internal fun valid(info: UpdateInfo) =
        info.version.matches(Regex("v?[0-9]+(?:[.][0-9]+){1,3}")) &&
            info.apkUrl == "https://github.com/$REPO/releases/download/${info.version}/$APK" &&
            info.digest.matches(sha256)

    fun currentVersion(c: Context): String =
        try { c.packageManager.getPackageInfo(c.packageName, 0).versionName ?: "0" } catch (e: Exception) { "0" }

    /** Runs on a background thread; calls [done] (on that thread) only if a newer release exists. */
    fun check(c: Context, done: (UpdateInfo) -> Unit) {
        Thread {
            var conn: HttpURLConnection? = null
            try {
                conn = URL("https://api.github.com/repos/$REPO/releases/latest")
                    .openConnection() as HttpURLConnection
                conn.connectTimeout = 8000
                conn.readTimeout = 8000
                conn.setRequestProperty("Accept", "application/vnd.github+json")
                conn.setRequestProperty("User-Agent", "ShareNet-Android")
                if (conn.responseCode != 200) return@Thread
                val json = JSONObject(conn.inputStream.readTextLimited(512 * 1024))
                val tag = json.getString("tag_name")
                val assets = json.getJSONArray("assets")
                if (!isNewer(tag, currentVersion(c))) return@Thread
                for (i in 0 until assets.length()) {
                    val a = assets.getJSONObject(i)
                    if (a.getString("name") != APK) continue
                    val info = UpdateInfo(tag, a.getString("browser_download_url"), a.optString("digest"))
                    if (valid(info)) done(info)
                    break
                }
            } catch (_: Exception) {
                // offline or rate-limited: ignore
            } finally {
                try { conn?.disconnect() } catch (_: Exception) {}
            }
        }.start()
    }

    /**
     * Downloads the APK of [info] inside the app (with progress) and hands it to the system installer.
     * Everything runs on a background thread; the callbacks are called on that thread.
     */
    fun downloadAndInstall(
        c: Context,
        info: UpdateInfo,
        onProgress: (Int) -> Unit,
        onError: (String) -> Unit,
    ) {
        Thread {
            var session: PackageInstaller.Session? = null
            var conn: HttpURLConnection? = null
            val installer = c.packageManager.packageInstaller
            var id = -1
            try {
                if (!valid(info)) { onError("آدرس دانلود معتبر نیست"); return@Thread }
                conn = URL(info.apkUrl).openConnection() as HttpURLConnection
                conn.instanceFollowRedirects = true
                conn.connectTimeout = 15000
                conn.readTimeout = 30000
                conn.setRequestProperty("User-Agent", "ShareNet-Android")
                if (conn.responseCode != 200) { onError("دانلود نشد (${conn.responseCode})"); return@Thread }
                require(conn.url.protocol == "https")
                val total = conn.contentLengthLong
                require(total == -1L || total in 1..MAX_SIZE)
                val hash = MessageDigest.getInstance("SHA-256")

                val params = PackageInstaller.SessionParams(PackageInstaller.SessionParams.MODE_FULL_INSTALL)
                params.setAppPackageName(c.packageName)
                if (total > 0) params.setSize(total)
                id = installer.createSession(params)
                val sess = installer.openSession(id)
                session = sess

                var done = 0L
                var lastPct = -1
                conn.inputStream.use { input ->
                    sess.openWrite("sharenet-update", 0, total).use { out ->
                        val buf = ByteArray(64 * 1024)
                        while (true) {
                            val n = input.read(buf)
                            if (n < 0) break
                            require(done + n <= MAX_SIZE)
                            hash.update(buf, 0, n)
                            out.write(buf, 0, n)
                            done += n
                            if (total > 0) {
                                val pct = (done * 100 / total).toInt().coerceAtMost(99)
                                if (pct != lastPct) { lastPct = pct; onProgress(pct) }
                            }
                        }
                        sess.fsync(out)
                    }
                }
                val actual = hash.digest().joinToString("") { "%02x".format(it) }
                if (done == 0L || (total > 0 && done != total) || "sha256:$actual" != info.digest) {
                    onError("فایل با نسخه اصلی مطابقت نداره. نصب متوقف شد.")
                    return@Thread
                }
                onProgress(100)

                val flags = PendingIntent.FLAG_UPDATE_CURRENT or
                    (if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0)
                val pi = PendingIntent.getBroadcast(
                    c, id, Intent(c, InstallReceiver::class.java).setPackage(c.packageName), flags
                )
                sess.commit(pi.intentSender)
                id = -1 // committed, the installer owns the session now
            } catch (e: Exception) {
                onError("دانلود نشد، اینترنت رو چک کن و دوباره امتحان کن")
            } finally {
                try { session?.close() } catch (_: Exception) {}
                if (id >= 0) try { installer.abandonSession(id) } catch (_: Exception) {}
                try { conn?.disconnect() } catch (_: Exception) {}
            }
        }.start()
    }

    fun isNewer(a: String, b: String): Boolean {
        fun parts(v: String) = v.trim().removePrefix("v").split(".").map { it.toIntOrNull() ?: 0 }
        val x = parts(a); val y = parts(b)
        for (i in 0 until maxOf(x.size, y.size)) {
            val p = x.getOrElse(i) { 0 }; val q = y.getOrElse(i) { 0 }
            if (p != q) return p > q
        }
        return false
    }
}
