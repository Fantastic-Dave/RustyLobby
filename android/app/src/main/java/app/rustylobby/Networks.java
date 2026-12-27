package app.rustylobby;

import android.content.Context;
import android.net.ConnectivityManager;
import android.net.LinkAddress;
import android.net.LinkProperties;
import android.net.Network;
import android.net.NetworkCapabilities;
import android.net.NetworkRequest;
import android.net.ProxyInfo;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.Map;

/** Tells Rust which networks there are, as only Java can on Android. Both of the app's processes use it. */
final class Networks {
    private static native void nativeNetworks(String[] names, String[] addresses, long[] handles, String proxy);

    private static final Map<Network, LinkProperties> links = new HashMap<>();
    private static final Map<Network, NetworkCapabilities> kinds = new HashMap<>();
    private static ConnectivityManager cm;

    private Networks() { }

    static synchronized void watch(Context c) {
        if (cm != null) return;
        cm = c.getApplicationContext().getSystemService(ConnectivityManager.class);
        if (cm == null) return;
        // The callback comes a moment later, and the first connection shouldn't have to wait for it.
        for (Network n : cm.getAllNetworks()) { links.put(n, cm.getLinkProperties(n)); kinds.put(n, cm.getNetworkCapabilities(n)); }
        tell();
        try {
            cm.registerNetworkCallback(new NetworkRequest.Builder().removeCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN).removeCapability(NetworkCapabilities.NET_CAPABILITY_TRUSTED).build(), new ConnectivityManager.NetworkCallback() {
                @Override public void onLinkPropertiesChanged(Network n, LinkProperties p) { synchronized (Networks.class) { links.put(n, p); tell(); } }
                @Override public void onCapabilitiesChanged(Network n, NetworkCapabilities k) { synchronized (Networks.class) { boolean first = !name(kinds.get(n)).equals(name(k)); kinds.put(n, k); if (first) tell(); } }
                @Override public void onLost(Network n) { synchronized (Networks.class) { links.remove(n); kinds.remove(n); tell(); } }
            });
        } catch (RuntimeException e) { android.util.Log.w("RustyLobby", "networks", e); }
    }

    /** Kept in the settings, so not translated. Android's own names, such as tun1, change with each connection. */
    private static String name(NetworkCapabilities k) {
        if (k == null) return "";
        if (k.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) return "VPN";
        if (k.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)) return "Wi-Fi";
        if (k.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR)) return "Mobile data";
        if (k.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)) return "Ethernet";
        return "Other";
    }

    private static void tell() {
        ArrayList<String> names = new ArrayList<>(), addresses = new ArrayList<>();
        ArrayList<Long> handles = new ArrayList<>();
        for (Map.Entry<Network, LinkProperties> e : links.entrySet()) {
            NetworkCapabilities k = kinds.get(e.getKey());
            LinkProperties p = e.getValue();
            // Carriers keep private networks for picture messages and calls, with no way to the internet.
            if (k == null || p == null || !k.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) && !k.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) continue;
            StringBuilder ips = new StringBuilder();
            for (LinkAddress a : p.getLinkAddresses()) if (!a.getAddress().isLinkLocalAddress()) { if (ips.length() > 0) ips.append(' '); ips.append(a.getAddress().getHostAddress()); }
            names.add(name(k));
            addresses.add(ips.toString());
            handles.add(e.getKey().getNetworkHandle());
        }
        long[] h = new long[handles.size()];
        for (int i = 0; i < h.length; i++) h[i] = handles.get(i);
        ProxyInfo x = cm.getDefaultProxy();
        String proxy = x == null || x.getHost() == null || x.getHost().isEmpty() ? "" : x.getHost() + ":" + x.getPort();
        nativeNetworks(names.toArray(new String[0]), addresses.toArray(new String[0]), h, proxy);
    }
}
