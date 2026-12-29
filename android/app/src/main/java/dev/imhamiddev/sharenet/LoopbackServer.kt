package dev.imhamiddev.sharenet

import java.io.IOException
import java.net.InetAddress
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.SynchronousQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit

/** No queue of accepted sockets. Refuse excess work immediately and unblock reads on stop. */
internal fun workers(limit: Int) = ThreadPoolExecutor(
    0, limit, 30, TimeUnit.SECONDS, SynchronousQueue()
)

internal class LoopbackServer(limit: Int, private val handle: (Socket) -> Unit) {
    private val pool = workers(limit)
    private val clients = ConcurrentHashMap.newKeySet<Socket>()
    private val listener = ServerSocket()
    val port get() = listener.localPort
    val stopped get() = listener.isClosed

    fun start(port: Int) {
        try {
            listener.reuseAddress = true
            listener.bind(InetSocketAddress(InetAddress.getByAddress(byteArrayOf(127, 0, 0, 1)), port))
            Thread({
                while (!stopped) {
                    val client = try {
                        listener.accept()
                    } catch (_: IOException) {
                        if (!stopped) Thread.sleep(100)
                        continue
                    }
                    clients.add(client)
                    try {
                        pool.execute {
                            try {
                                if (!stopped) handle(client)
                            } finally {
                                release(client)
                            }
                        }
                    } catch (_: RejectedExecutionException) {
                        release(client)
                    }
                }
            }, "ShareNet-accept-${this.port}").start()
        } catch (e: Exception) {
            stop()
            throw e
        }
    }

    private fun release(client: Socket) {
        clients.remove(client)
        try { client.close() } catch (_: IOException) {}
    }

    fun stop() {
        try { listener.close() } catch (_: IOException) {}
        pool.shutdownNow()
        clients.forEach { release(it) }
    }
}
