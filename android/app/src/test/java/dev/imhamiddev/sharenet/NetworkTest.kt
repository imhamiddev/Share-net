package dev.imhamiddev.sharenet

import java.io.DataInputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketException
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicLong
import org.junit.Assert.*
import org.junit.Test

class NetworkTest {
    private val loopback = InetAddress.getByName("127.0.0.1")
    private fun connect(port: Int) = Socket(loopback, port).apply { soTimeout = 3000 }
    private fun Socket.read(n: Int) = ByteArray(n).also { DataInputStream(getInputStream()).readFully(it) }
    private fun Socket.send(vararg bytes: Int) = getOutputStream().write(ByteArray(bytes.size) { bytes[it].toByte() })
    private fun Socket.expectClosed() {
        try {
            assertEquals(-1, getInputStream().read())
        } catch (_: SocketException) { /* reset is also a closed connection */ }
    }

    @Test fun socksNegotiationAndShutdown() {
        val server = Socks5Server(0)
        server.start()
        try {
            connect(server.localPort).use {
                it.send(5, 1, 2)
                assertArrayEquals(byteArrayOf(5, -1), it.read(2))
                it.expectClosed()
            }
            connect(server.localPort).use {
                it.send(5, 2, 2, 0, 5, 1, 0, 3, 0)
                assertArrayEquals(byteArrayOf(5, 0), it.read(2))
                assertEquals(8, it.read(10)[1].toInt())
            }
            connect(server.localPort).use {
                it.send(5, 1, 0, 5, 128, 0, 1, 0, 0, 0, 0, 0, 0)
                assertEquals(44, it.read(44).size)
            }
            connect(server.localPort).use {
                it.send(5, 1, 0)
                it.read(2)
                server.stop()
                it.expectClosed()
            }
        } finally { server.stop() }
    }

    @Test fun relayAndStopBothEnds() {
        val server = Socks5Server(0)
        server.start()
        try {
            ServerSocket(0, 1, loopback).use { target ->
                target.soTimeout = 3000
                connect(server.localPort).use { c ->
                    c.send(5, 1, 0, 5, 1, 0, 1, 127, 0, 0, 1, target.localPort shr 8, target.localPort, 42)
                    assertEquals(0, c.read(12)[3].toInt())
                    target.accept().use { remote ->
                        remote.soTimeout = 3000
                        assertArrayEquals(byteArrayOf(42), remote.read(1))
                        remote.send(99)
                        assertArrayEquals(byteArrayOf(99), c.read(1))
                        server.stop()
                        c.expectClosed()
                        remote.expectClosed()
                    }
                }
            }
        } finally { server.stop() }
    }

    @Test fun udpFramesAndStopWithLiveFlow() {
        val flows = AtomicInteger()
        val gateway = UdpGateway(0, AtomicLong(), AtomicLong(), flows)
        gateway.start()
        try {
            DatagramSocket(0, loopback).use { target ->
                target.soTimeout = 3000
                connect(gateway.localPort).use { c ->
                    c.send(0, 3, 1, 0, 1)
                    assertArrayEquals(byteArrayOf(0, 3, 1, 0, 1), c.read(5))
                    c.send(0, 11, 2, 0, 1, 1, 127, 0, 0, 1, target.localPort shr 8, target.localPort, 7)
                    val pkt = DatagramPacket(ByteArray(20), 20)
                    target.receive(pkt)
                    assertEquals(7, pkt.data[0].toInt())
                    target.send(pkt)
                    assertEquals(7, c.read(13).last().toInt())
                    // The preceding frame's bytes must never complete a truncated address.
                    c.send(0, 4, 2, 0, 2, 1)
                    assertArrayEquals(byteArrayOf(0, 3, 32, 0, 2), c.read(5))
                    assertEquals(1, flows.get())
                    gateway.stop()
                    c.expectClosed()
                    for (i in 1..100) {
                        if (flows.get() == 0) break
                        Thread.sleep(10)
                    }
                    assertEquals(0, flows.get())
                }
            }
        } finally { gateway.stop() }
    }

    @Test fun updateSourceAndResponseLimits() {
        val info = UpdateInfo("v1.3.0",
            "https://github.com/imhamiddev/Share-net/releases/download/v1.3.0/ShareNet-Android.apk",
            "sha256:" + "a".repeat(64))
        assertTrue(UpdateChecker.valid(info))
        assertFalse(UpdateChecker.valid(info.copy(digest = "")))
        assertFalse(UpdateChecker.valid(info.copy(apkUrl = info.apkUrl.replace("Share-net", "other"))))
        assertFalse(UpdateChecker.valid(info.copy(version = "v1.4.0")))
        assertEquals("abcd", "abcd".byteInputStream().readTextLimited(4))
        assertThrows(IllegalArgumentException::class.java) { "abcde".byteInputStream().readTextLimited(4) }
    }
}
