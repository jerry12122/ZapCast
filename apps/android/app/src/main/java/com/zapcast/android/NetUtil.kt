package com.zapcast.android

import android.content.Context
import android.net.wifi.WifiManager
import java.net.Inet4Address
import java.net.NetworkInterface

object NetUtil {
    fun ipv4Addresses(): List<String> {
        val out = ArrayList<String>()
        val ifaces = NetworkInterface.getNetworkInterfaces() ?: return out
        for (iface in ifaces) {
            if (!iface.isUp || iface.isLoopback) continue
            val name = iface.name.lowercase()
            if (name.startsWith("tun") || name.startsWith("wg") || name.contains("tailscale")) continue
            for (addr in iface.inetAddresses) {
                if (addr is Inet4Address && !addr.isLoopbackAddress && !addr.isLinkLocalAddress) {
                    val ip = addr.hostAddress ?: continue
                    if (ip.startsWith("100.")) continue
                    out += ip
                }
            }
        }
        return out.distinct()
    }

    fun primaryIpv4(): String = ipv4Addresses().firstOrNull() ?: "127.0.0.1"

    fun acquireMulticastLock(ctx: Context): WifiManager.MulticastLock? {
        val wifi = ctx.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager ?: return null
        return wifi.createMulticastLock("zapcast-mdns").apply {
            setReferenceCounted(true)
            acquire()
        }
    }
}
