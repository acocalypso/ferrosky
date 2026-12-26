// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
package io.github.acocalypso.ferrosky;

import android.os.Build;
import com.getcapacitor.JSObject;
import com.getcapacitor.PermissionState;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;
import com.getcapacitor.annotation.Permission;
import com.getcapacitor.annotation.PermissionCallback;

/** Asks for access to the local network, which Android 17 and newer require to reach a daemon. */
@CapacitorPlugin(
    name = "LocalNetwork",
    permissions = @Permission(alias = LocalNetworkPlugin.ALIAS, strings = { "android.permission.ACCESS_LOCAL_NETWORK" })
)
public class LocalNetworkPlugin extends Plugin {

    static final String ALIAS = "localNetwork";
    private static final int ANDROID_17 = 37;

    /** Resolves with {@code granted}; asks the user when needed. */
    @PluginMethod
    public void request(PluginCall call) {
        if (allowed()) {
            answer(call);
        } else {
            requestPermissionForAlias(ALIAS, call, "asked");
        }
    }

    @PermissionCallback
    private void asked(PluginCall call) {
        answer(call);
    }

    private boolean allowed() {
        return Build.VERSION.SDK_INT < ANDROID_17 || getPermissionState(ALIAS) == PermissionState.GRANTED;
    }

    private void answer(PluginCall call) {
        call.resolve(new JSObject().put("granted", allowed()));
    }
}
