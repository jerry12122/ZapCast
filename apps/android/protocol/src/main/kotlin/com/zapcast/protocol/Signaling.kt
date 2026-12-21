package com.zapcast.protocol

import java.io.BufferedReader
import java.io.InputStreamReader
import java.io.OutputStream
import java.net.InetSocketAddress
import java.net.ServerSocket
import java.net.Socket
import java.net.SocketTimeoutException
import java.nio.charset.StandardCharsets

sealed class SignalError(message: String, cause: Throwable? = null) : Exception(message, cause) {
    class Io(cause: Throwable) : SignalError("network error: ${cause.message}", cause)
    data object Closed : SignalError("connection closed")
    class BadMessage(msg: String) : SignalError("bad message: $msg")
    data object BadMac : SignalError("message authentication failed")
}

class Conn private constructor(
    private val socket: Socket,
    private val reader: BufferedReader,
    private val writer: OutputStream,
) {
    val peer = socket.remoteSocketAddress
    @Volatile private var auth: Pair<ByteArray, String>? = null

    fun setAuth(key: ByteArray, connNonce: String) {
        auth = key to connNonce
    }

    fun isAuthenticated(): Boolean = auth != null

    fun setReadTimeout(ms: Int) {
        socket.soTimeout = ms
    }

    @Synchronized
    fun send(msg: Message) {
        try {
            val mac = auth?.let { (k, n) -> Pairing.messageMac(k, n, msg.macInput()) }
            val line = Envelope(msg, mac).toLine()
            writer.write(line.toByteArray(StandardCharsets.UTF_8))
            writer.flush()
        } catch (e: Exception) {
            throw SignalError.Io(e)
        }
    }

    fun recv(): Message {
        val line = try {
            reader.readLine()
        } catch (e: SocketTimeoutException) {
            throw SignalError.Io(e)
        } catch (e: Exception) {
            throw SignalError.Io(e)
        } ?: throw SignalError.Closed
        if (line.length > 64 * 1024) throw SignalError.BadMessage("too long")
        val env = try {
            Envelope.fromLine(line)
        } catch (e: Exception) {
            throw SignalError.BadMessage(e.message ?: "parse")
        }
        auth?.let { (key, nonce) ->
            val mac = env.mac
            if (mac == null || !Pairing.verifyMessage(key, nonce, env.msg.macInput(), mac)) {
                throw SignalError.BadMac
            }
        }
        return env.msg
    }

    fun localAddress() = socket.localSocketAddress as InetSocketAddress
    fun remoteAddress() = socket.remoteSocketAddress as InetSocketAddress

    fun shutdown() {
        try { socket.shutdownInput() } catch (_: Exception) {}
        try { socket.shutdownOutput() } catch (_: Exception) {}
        try { socket.close() } catch (_: Exception) {}
    }

    companion object {
        fun wrap(socket: Socket): Conn {
            socket.tcpNoDelay = true
            val reader = BufferedReader(InputStreamReader(socket.getInputStream(), StandardCharsets.UTF_8))
            return Conn(socket, reader, socket.getOutputStream())
        }

        fun connect(host: String, port: Int, timeoutMs: Int): Conn {
            val socket = Socket()
            socket.connect(InetSocketAddress(host, port), timeoutMs)
            return wrap(socket)
        }

        fun listen(port: Int): ServerSocket {
            return try {
                ServerSocket(port)
            } catch (_: Exception) {
                ServerSocket(0)
            }
        }
    }
}

fun isTimeout(e: SignalError): Boolean {
    val c = e.cause
    return e is SignalError.Io && (c is SocketTimeoutException || c?.message?.contains("timed out", true) == true)
}
