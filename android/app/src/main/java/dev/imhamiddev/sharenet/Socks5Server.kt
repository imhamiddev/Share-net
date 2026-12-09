package dev.imhamiddev.sharenet

import java.io.BufferedInputStream
import java.io.DataInputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.nio.ByteBuffer
import java.util.concurrent.Executors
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
        const val MAX_OPEN_SOCKETS = 4096
    }

    private val pool = Executors.newCachedThreadPool()
    @Volatile private var server: ServerSocket? = null

    /** Every socket we opened (clients and remote ends), so stop() can close them all. */
    private val open: MutableSet<Socket> =
        java.util.Collections.newSetFromMap(java.util.concurrent.ConcurrentHashMap<Socket, Boolean>())

    val activeConnections = AtomicInteger(0)
    val totalConnections = AtomicLong(0)
    val bytesUp = AtomicLong(0)
    val bytesDown = AtomicLong(0)

    /** Open UDP flows (filled in by [UdpGateway]); only reported to the PC app. */
    val udpFlows = AtomicInteger(0)
    private val startedAt = System.currentTimeMillis()

    fun start() {
        val s = ServerSocket()
        s.reuseAddress = true
        s.bind(InetSocketAddress(InetAddress.getByAddress(byteArrayOf(127, 0, 0, 1)), port))
        server = s
        pool.execute {
            while (!s.isClosed) {
                try {
                    val c = s.accept()
                    if (open.size >= MAX_OPEN_SOCKETS) {
                        // far more than any real use: refuse instead of running out of threads / fds
                        try { c.close() } catch (_: IOException) {}
                        continue
                    }
                    open.add(c)
                    pool.execute { handle(c) }
                } catch (e: IOException) {
                    break
                }
            }
        }
    }

    fun stop() {
        try { server?.close() } catch (_: IOException) {}
        pool.shutdownNow()
        for (c in open.toList()) {
            try { c.close() } catch (_: IOException) {}
        }
        open.clear()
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
            input.readFully(ByteArray(nMethods))
            out.write(byteArrayOf(5, 0))
            out.flush()

            if (input.readUnsignedByte() != 5) return
            val cmd = input.readUnsignedByte()
            input.readUnsignedByte() // reserved
            val host: String = when (input.readUnsignedByte()) {
                1 -> {
                    val b = ByteArray(4); input.readFully(b)
                    InetAddress.getByAddress(b).hostAddress ?: return
                }
                3 -> {
                    val len = input.readUnsignedByte()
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
            counted = true
            activeConnections.incrementAndGet()
            totalConnections.incrementAndGet()

            val r = Socket()
            remote = r
            open.add(r)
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
            val up = Thread {
                pipe(input, rOut, bytesUp)
                try { r.shutdownOutput() } catch (_: IOException) {}
            }
            up.isDaemon = true
            up.start()
            pipe(rIn, out, bytesDown)
            try { client.shutdownOutput() } catch (_: IOException) {}
            up.join(2_000)
        } catch (_: Exception) {
            // connection dropped; nothing to do
        } finally {
            try { remote?.close() } catch (_: IOException) {}
            try { client.close() } catch (_: IOException) {}
            remote?.let { open.remove(it) }
            open.remove(client)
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
                dst.flush()
                counter.addAndGet(n.toLong())
            }
        } catch (_: IOException) {
        }
    }
}
