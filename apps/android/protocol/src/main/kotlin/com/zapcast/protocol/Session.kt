package com.zapcast.protocol

enum class ProtocolKind { Native, AirPlay, Web }
enum class MediaKind { Mirror, AudioOnly }

data class Source(val id: Long, val protocol: ProtocolKind, val kind: MediaKind, val name: String)

sealed class SessionState {
    data object Idle : SessionState()
    data class Pending(val request: Source, val current: Source?) : SessionState()
    data class Active(val source: Source) : SessionState()
}

sealed class SessionAction {
    data class Preempt(val old: Source, val by: String) : SessionAction()
    data class Present(val source: Source) : SessionAction()
    data class AskConfirm(val source: Source) : SessionAction()
    data class Reject(val source: Source) : SessionAction()
    data object ShowStandby : SessionAction()
}

class SessionManager(var confirmRequired: Boolean) {
    var state: SessionState = SessionState.Idle
        private set

    fun active(): Source? = when (val s = state) {
        is SessionState.Active -> s.source
        is SessionState.Pending -> s.current
        SessionState.Idle -> null
    }

    @Synchronized
    fun request(src: Source): List<SessionAction> {
        val out = ArrayList<SessionAction>()
        val current = when (val s = state) {
            SessionState.Idle -> null
            is SessionState.Active -> s.source
            is SessionState.Pending -> {
                out += SessionAction.Reject(s.request)
                s.current
            }
        }
        if (confirmRequired) {
            out += SessionAction.AskConfirm(src)
            state = SessionState.Pending(src, current)
        } else {
            out += switchTo(current, src)
        }
        return out
    }

    private fun switchTo(current: Source?, src: Source): List<SessionAction> {
        val out = ArrayList<SessionAction>()
        if (current != null && current.id != src.id) {
            out += SessionAction.Preempt(current, src.name)
        }
        out += SessionAction.Present(src)
        state = SessionState.Active(src)
        return out
    }

    @Synchronized
    fun answer(id: Long, accept: Boolean): List<SessionAction> {
        val s = state
        if (s is SessionState.Pending && s.request.id == id) {
            return if (accept) {
                switchTo(s.current, s.request)
            } else {
                state = if (s.current != null) SessionState.Active(s.current) else SessionState.Idle
                listOf(SessionAction.Reject(s.request))
            }
        }
        return emptyList()
    }

    @Synchronized
    fun ended(id: Long): List<SessionAction> {
        return when (val s = state) {
            is SessionState.Active -> if (s.source.id == id) {
                state = SessionState.Idle
                listOf(SessionAction.ShowStandby)
            } else emptyList()
            is SessionState.Pending -> when {
                s.request.id == id -> {
                    state = if (s.current != null) SessionState.Active(s.current) else SessionState.Idle
                    emptyList()
                }
                s.current?.id == id -> {
                    state = SessionState.Pending(s.request, null)
                    listOf(SessionAction.ShowStandby)
                }
                else -> emptyList()
            }
            SessionState.Idle -> emptyList()
        }
    }
}
