package dev.imhamiddev.sharenet

import java.io.BufferedInputStream
import java.io.DataInputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

/**
 * Minimal SOCKS5 server (CONNECT, plus a private stats command) bound to 127.0.0.1.
 * The PC reaches it through `adb forward`. Every outgoing socket is created by
 * this app, so it follows the phone's active network (including a running VPN).
 * Hostnames are resolved on the phone, so DNS also goes through the phone.
 */
class Socks5Server(private val port: Int) {

    private companion object {
        const val HANDSHAKE_TIMEOUT_MS = 15_000
        const val MAX_CLIENTS = 192
    }

    private val listener = LoopbackServer(MAX_CLIENTS, ::handle)
    internal val localPort get() = listener.port
    private val upstream = workers(MAX_CLIENTS)
    private val remotes = java.util.concurrent.ConcurrentHashMap.newKeySet<Socket>()

    @Volatile private var lastClient = System.nanoTime()

    // The desktop regularly checks the proxy, even if it has no traffic.
    fun recentlyUsed() = System.nanoTime() - lastClient < 60_000_000_000L

    val activeConnections = AtomicInteger(0)
    val totalConnections = AtomicLong(0)
    val bytesUp = AtomicLong(0)
    val bytesDown = AtomicLong(0)

    /** Open UDP flows (filled in by [UdpGateway]); only reported to the PC app. */
    val udpFlows = AtomicInteger(0)
    private val startedAt = System.currentTimeMillis()

    fun start() = listener.start(port)

    fun stop() {
        listener.stop()
        upstream.shutdownNow()
        remotes.forEach { try { it.close() } catch (_: IOException) {} }
    }

    private fun reply(out: OutputStream, code: Int) {
        out.write(byteArrayOf(5, code.toByte(), 0, 1, 0, 0, 0, 0, 0, 0))
        out.flush()
    }

    /**
     * Private "stats" command used by the PC app (SOCKS5 command 0x80). Answer = a normal 10-byte
     * reply header followed by: bytesUp(8) bytesDown(8) activeConnections(4) udpFlows(4) startedAtMs(8).
     */
    private fun sendStats(out: OutputStream) {
        val b = ByteBuffer.allocate(10 + 8 + 8 + 4 + 4 + 8)
        b.put(byteArrayOf(5, 0, 0, 1, 0, 0, 0, 0, 0, 0))
        b.putLong(bytesUp.get())
        b.putLong(bytesDown.get())
        b.putInt(activeConnections.get())
        b.putInt(udpFlows.get())
        b.putLong(startedAt)
        out.write(b.array())
        out.flush()
    }

    private fun handle(client: Socket) {
        var counted = false
        var remote: Socket? = null
        try {
            client.tcpNoDelay = true
            // a client that connects and then says nothing must not keep a thread forever
            client.soTimeout = HANDSHAKE_TIMEOUT_MS
            val input = DataInputStream(BufferedInputStream(client.getInputStream()))
            val out = client.getOutputStream()

            if (input.readUnsignedByte() != 5) return
            val nMethods = input.readUnsignedByte()
            val methods = ByteArray(nMethods)
            input.readFully(methods)
            if (0.toByte() !in methods) {
                out.write(byteArrayOf(5, -1))
                return
            }
            lastClient = System.nanoTime()
            out.write(byteArrayOf(5, 0))
            out.flush()

            if (input.readUnsignedByte() != 5) return
            val cmd = input.readUnsignedByte()
            if (input.readUnsignedByte() != 0) { reply(out, 1); return }
            val host: String = when (input.readUnsignedByte()) {
                1 -> {
                    val b = ByteArray(4); input.readFully(b)
                    InetAddress.getByAddress(b).hostAddress ?: return
                }
                3 -> {
                    val len = input.readUnsignedByte()
                    if (len == 0) { reply(out, 8); return }
                    val b = ByteArray(len); input.readFully(b)
                    String(b, Charsets.UTF_8)
                }
                4 -> {
                    val b = ByteArray(16); input.readFully(b)
                    InetAddress.getByAddress(b).hostAddress ?: return
                }
                else -> { reply(out, 8); return }
            }
            val dstPort = input.readUnsignedShort()

            if (cmd == 0x80) { sendStats(out); return }
            if (cmd != 1) { reply(out, 7); return }
            if (dstPort == 0 || '\u0000' in host) { reply(out, 1); return }
            counted = true
            activeConnections.incrementAndGet()
            totalConnections.incrementAndGet()

            val r = Socket()
            remote = r
            remotes.add(r)
            if (listener.stopped) return
            try {
                r.tcpNoDelay = true
                r.connect(InetSocketAddress(host, dstPort), 12_000)
            } catch (e: IOException) {
                reply(out, 4)
                return
            }
            reply(out, 0)
            client.soTimeout = 0 // the relay phase may be idle for a long time

            val rIn = r.getInputStream()
            val rOut = r.getOutputStream()
            val up = upstream.submit {
                pipe(input, rOut, bytesUp)
                try { r.shutdownOutput() } catch (_: IOException) {}
            }
            pipe(rIn, out, bytesDown)
            try { client.shutdownOutput() } catch (_: IOException) {}
            up.get(2, java.util.concurrent.TimeUnit.SECONDS)
        } catch (_: Exception) {
            // connection dropped; nothing to do
        } finally {
            try { remote?.close() } catch (_: IOException) {}
            remote?.let { remotes.remove(it) }
            if (counted) activeConnections.decrementAndGet()
        }
    }

    private fun pipe(src: InputStream, dst: OutputStream, counter: AtomicLong) {
        val buf = ByteArray(32 * 1024)
        try {
            while (true) {
                val n = src.read(buf)
                if (n < 0) break
                dst.write(buf, 0, n)
                counter.addAndGet(n.toLong())
            }
        } catch (_: IOException) {
        }
    }
}
