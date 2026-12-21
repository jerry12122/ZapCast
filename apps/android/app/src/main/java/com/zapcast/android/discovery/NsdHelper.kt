package com.zapcast.android.discovery

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import com.zapcast.protocol.Advert
import com.zapcast.protocol.FoundViewer
import com.zapcast.protocol.Zapcast
import java.util.concurrent.ConcurrentHashMap

class NsdHelper(context: Context) {
    private val nsd = context.applicationContext.getSystemService(Context.NSD_SERVICE) as NsdManager
    private val found = ConcurrentHashMap<String, FoundViewer>()
    private var discovery: NsdManager.DiscoveryListener? = null
    private var registration: NsdManager.RegistrationListener? = null
    @Volatile var onChange: (() -> Unit)? = null

    fun snapshot(): List<FoundViewer> = found.values.sortedBy { it.advert.name }

    fun startBrowse(ownId: String) {
        stopBrowse()
        val listener = object : NsdManager.DiscoveryListener {
            override fun onStartDiscoveryFailed(serviceType: String?, errorCode: Int) {}
            override fun onStopDiscoveryFailed(serviceType: String?, errorCode: Int) {}
            override fun onDiscoveryStarted(serviceType: String?) {}
            override fun onDiscoveryStopped(serviceType: String?) {}
            override fun onServiceLost(serviceInfo: NsdServiceInfo) {
                found.remove(serviceInfo.serviceName)
                onChange?.invoke()
            }
            override fun onServiceFound(serviceInfo: NsdServiceInfo) {
                resolve(serviceInfo, ownId)
            }
        }
        discovery = listener
        nsd.discoverServices(Zapcast.SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, listener)
    }

    fun stopBrowse() {
        discovery?.let {
            try { nsd.stopServiceDiscovery(it) } catch (_: Exception) {}
        }
        discovery = null
    }

    fun publish(advert: Advert) {
        unpublish()
        val info = NsdServiceInfo().apply {
            serviceName = "${advert.name} (${advert.deviceId.take(6)})"
            serviceType = Zapcast.SERVICE_TYPE
            port = advert.port
            for ((k, v) in advert.txt()) {
                setAttribute(k, v)
            }
        }
        val listener = object : NsdManager.RegistrationListener {
            override fun onRegistrationFailed(serviceInfo: NsdServiceInfo?, errorCode: Int) {}
            override fun onUnregistrationFailed(serviceInfo: NsdServiceInfo?, errorCode: Int) {}
            override fun onServiceRegistered(serviceInfo: NsdServiceInfo?) {}
            override fun onServiceUnregistered(serviceInfo: NsdServiceInfo?) {}
        }
        registration = listener
        nsd.registerService(info, NsdManager.PROTOCOL_DNS_SD, listener)
    }

    fun unpublish() {
        registration?.let {
            try { nsd.unregisterService(it) } catch (_: Exception) {}
        }
        registration = null
    }

    private fun resolve(serviceInfo: NsdServiceInfo, ownId: String) {
        val cb = object : NsdManager.ResolveListener {
            override fun onResolveFailed(serviceInfo: NsdServiceInfo?, errorCode: Int) {}
            override fun onServiceResolved(info: NsdServiceInfo) {
                val attrs = HashMap<String, String>()
                if (Build.VERSION.SDK_INT >= 21) {
                    for ((k, v) in info.attributes) {
                        attrs[k] = v?.toString(Charsets.UTF_8) ?: ""
                    }
                }
                val (advert, proto) = Advert.parseTxt({ attrs[it] }, info.port)
                if (advert.deviceId == ownId || advert.deviceId.isEmpty()) return
                val host = info.host?.hostAddress ?: return
                if (host.contains(':')) return
                found[info.serviceName] = FoundViewer(info.serviceName, advert, listOf(host), proto)
                onChange?.invoke()
            }
        }
        try {
            nsd.resolveService(serviceInfo, cb)
        } catch (_: Exception) {
        }
    }
}
