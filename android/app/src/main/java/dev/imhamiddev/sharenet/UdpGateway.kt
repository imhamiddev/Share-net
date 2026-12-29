package dev.imhamiddev.sharenet

import java.io.BufferedInputStream
import java.io.DataInputStream
import java.io.IOException
import java.io.OutputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.Socket
import java.net.SocketTimeoutException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong

/**
 * UDP gateway ("udpgw") bound to 127.0.0.1. `adb forward` can only carry TCP, so the PC's tunnel
 * (tun2proxy --udpgw-server) wraps every UDP datagram in a small TCP frame and sends it here; this
 * class unwraps it, sends the datagram from the phone (so it follows the phone's network / VPN) and
 * wraps any reply the same way.
 *
 * Frame (all numbers big-endian):
 *   LEN(2)  FLAGS(1)  CONN_ID(2)  [ATYP(1) ADDR(4|16|1+n) PORT(2)  DATA...]
 *   FLAGS: 0x01 keep-alive, 0x02 data (has ADDR/PORT/DATA), 0x20 error
 * LEN counts everything after the LEN field. One TCP connection can carry many CONN_IDs.
 */
class UdpGateway(
    private val port: Int,
    private val bytesUp: AtomicLong,
    private val bytesDown: AtomicLong,
    private val flowCount: AtomicInteger,
) {
    companion object {
        private const val FLAG_KEEPALIVE = 0x01
        private const val FLAG_DATA = 0x02
        private const val FLAG_ERROR = 0x20
        private const val MAX_FLOWS_PER_CONNECTION = 256
        private const val POLL_MS = 30_000
        private const val IDLE_MS = 120_000L
    }

    private val listener = LoopbackServer(32, ::handle)
    internal val localPort get() = listener.port
    // Shared across all TCP sessions, including reconnects.
    private val pool = workers(MAX_FLOWS_PER_CONNECTION)

    fun start() = listener.start(port)

    fun stop() {
        listener.stop()
        pool.shutdownNow()
    }

    private class Flow(val socket: DatagramSocket) {
        @Volatile var lastActivity = System.nanoTime()
    }

    private fun handle(client: Socket) {
        val flows = ConcurrentHashMap<Int, Flow>()
        val outLock = Any()
        try {
            client.tcpNoDelay = true
            val input = DataInputStream(BufferedInputStream(client.getInputStream()))
            val out = client.getOutputStream()

            client.soTimeout = 15_000
            var frame = ByteArray(2048)
            while (!listener.stopped) {
                val len = input.readUnsignedShort()
                if (len < 3) return // malformed frame: drop the connection, tun2proxy reconnects
                if (len > frame.size) frame = ByteArray(len)
                val p = frame
                input.readFully(p, 0, len)
                client.soTimeout = 180_000

                val flags = p[0].toInt() and 0xFF
                val connId = ((p[1].toInt() and 0xFF) shl 8) or (p[2].toInt() and 0xFF)

                if ((flags and FLAG_KEEPALIVE) != 0) {
                    writeFrame(out, outLock, FLAG_KEEPALIVE, connId, null, 0, null, 0)
                    continue
                }
                if ((flags and FLAG_DATA) == 0) continue // errors / unknown frames from the PC: ignore

                try {
                    forward(p, len, connId, flows, out, outLock)
                } catch (e: IndexOutOfBoundsException) {
                    writeFrame(out, outLock, FLAG_ERROR, connId, null, 0, null, 0)
                } catch (e: IOException) {
                    // network unreachable, no IPv6, ... -> tell the PC this flow failed
                    closeFlow(flows, connId)
                    writeFrame(out, outLock, FLAG_ERROR, connId, null, 0, null, 0)
                }
            }
        } catch (_: Exception) {
            // PC side closed the connection
        } finally {
            flows.keys.forEach { closeFlow(flows, it) }
        }
    }

    /** Parse one DATA frame and send its payload out as a real UDP datagram. */
    private fun forward(
        p: ByteArray, len: Int, connId: Int,
        flows: ConcurrentHashMap<Int, Flow>, out: OutputStream, outLock: Any,
    ) {
        // The receive buffer can be larger than this frame. Never read a previous frame's tail.
        if (len < 8) throw IOException("short address")
        var i = 3
        val host: String = when (p[i++].toInt() and 0xFF) {
            1 -> {
                if (i + 6 > len) throw IOException("short IPv4")
                val a = p.copyOfRange(i, i + 4); i += 4
                InetAddress.getByAddress(a).hostAddress ?: return
            }
            4 -> {
                if (i + 18 > len) throw IOException("short IPv6")
                val a = p.copyOfRange(i, i + 16); i += 16
                InetAddress.getByAddress(a).hostAddress ?: return
            }
            3 -> {
                val n = p[i++].toInt() and 0xFF
                if (n == 0 || i + n + 2 > len) throw IOException("invalid host")
                val h = String(p, i, n, Charsets.UTF_8); i += n
                h
            }
            else -> {
                writeFrame(out, outLock, FLAG_ERROR, connId, null, 0, null, 0)
                return
            }
        }
        val dstPort = ((p[i].toInt() and 0xFF) shl 8) or (p[i + 1].toInt() and 0xFF)
        i += 2
        val dataLen = len - i
        if (dstPort == 0 || dataLen > 65_507 || '\u0000' in host) throw IOException("invalid datagram")

        val dst = InetSocketAddress(host, dstPort)
        if (dst.isUnresolved) {
            writeFrame(out, outLock, FLAG_ERROR, connId, null, 0, null, 0)
            return
        }

        var flow = flows[connId]
        if (flow == null) {
            if (flows.size >= MAX_FLOWS_PER_CONNECTION) {
                writeFrame(out, outLock, FLAG_ERROR, connId, null, 0, null, 0)
                return
            }
            val s = DatagramSocket()
            val f = Flow(s)
            flows[connId] = f
            flowCount.incrementAndGet()
            try {
                s.soTimeout = POLL_MS
                pool.execute { receiveLoop(f, connId, flows, out, outLock) }
            } catch (e: RejectedExecutionException) {
                throw IOException("gateway at capacity", e)
            }
            flow = f
        }
        flow.lastActivity = System.nanoTime()
        flow.socket.send(DatagramPacket(p, i, dataLen, dst))
        bytesUp.addAndGet(dataLen.toLong())
    }

    /** Wait for replies on one flow and wrap them back for the PC. Ends when the flow is idle. */
    private fun receiveLoop(
        f: Flow, connId: Int,
        flows: ConcurrentHashMap<Int, Flow>, out: OutputStream, outLock: Any,
    ) {
        val buf = ByteArray(65_507)
        val pkt = DatagramPacket(buf, buf.size)
        try {
            while (!f.socket.isClosed) {
                pkt.length = buf.size
                try {
                    f.socket.receive(pkt)
                } catch (_: SocketTimeoutException) {
                    if (System.nanoTime() - f.lastActivity > IDLE_MS * 1_000_000L) break
                    continue
                }
                f.lastActivity = System.nanoTime()
                bytesDown.addAndGet(pkt.length.toLong())
                val src = pkt.address?.address ?: continue
                writeFrame(out, outLock, FLAG_DATA, connId, src, pkt.port, buf, pkt.length)
            }
        } catch (_: IOException) {
            // socket closed or PC connection gone
        } finally {
            if (flows.remove(connId, f)) flowCount.decrementAndGet()
            try { f.socket.close() } catch (_: Exception) {}
        }
    }

    private fun closeFlow(flows: ConcurrentHashMap<Int, Flow>, connId: Int) {
        val f = flows.remove(connId) ?: return
        flowCount.decrementAndGet()
        try { f.socket.close() } catch (_: Exception) {}
    }

    private fun writeFrame(
        out: OutputStream, lock: Any, flags: Int, connId: Int,
        addr: ByteArray?, port: Int, data: ByteArray?, dataLen: Int,
    ) {
        val addrLen = if (addr == null) 0 else 1 + addr.size + 2
        val len = 3 + addrLen + dataLen
        val b = ByteArray(2 + len)
        b[0] = (len shr 8).toByte()
        b[1] = len.toByte()
        b[2] = flags.toByte()
        b[3] = (connId shr 8).toByte()
        b[4] = connId.toByte()
        var i = 5
        if (addr != null) {
            b[i++] = if (addr.size == 4) 1 else 4
            System.arraycopy(addr, 0, b, i, addr.size)
            i += addr.size
            b[i++] = (port shr 8).toByte()
            b[i++] = port.toByte()
        }
        if (data != null && dataLen > 0) System.arraycopy(data, 0, b, i, dataLen)
        synchronized(lock) {
            out.write(b)
            out.flush()
        }
    }
}
