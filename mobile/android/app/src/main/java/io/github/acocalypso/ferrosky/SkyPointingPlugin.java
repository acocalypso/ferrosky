// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
package io.github.acocalypso.ferrosky;

import android.content.Context;
import android.hardware.GeomagneticField;
import android.hardware.Sensor;
import android.hardware.SensorEvent;
import android.hardware.SensorEventListener;
import android.hardware.SensorManager;
import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;
import org.json.JSONObject;

/** Tells the page where the back camera points, for the sky map. Needs no permission. */
@CapacitorPlugin(name = "SkyPointing")
public class SkyPointingPlugin extends Plugin implements SensorEventListener {

    private static final int PERIOD_US = 33_000;

    private final float[] matrix = new float[9];
    private SensorManager sensors;
    private Sensor rotation;
    private volatile boolean running;
    private volatile float declinationDeg;
    private volatile boolean trueNorth;

    @Override
    public void load() {
        sensors = (SensorManager) getContext().getSystemService(Context.SENSOR_SERVICE);
        // Uses the compass; the game rotation vector would start at any angle.
        rotation = sensors == null ? null : sensors.getDefaultSensor(Sensor.TYPE_ROTATION_VECTOR);
    }

    /** Starts the events; the place of the observatory gives the magnetic declination. */
    @PluginMethod
    public void start(PluginCall call) {
        Double latitude = call.getDouble("latitudeDeg");
        Double longitude = call.getDouble("longitudeDeg");
        trueNorth = latitude != null && longitude != null;
        declinationDeg = 0;
        if (trueNorth) {
            float elevation = call.getDouble("elevationM", 0.0).floatValue();
            declinationDeg = new GeomagneticField(
                latitude.floatValue(),
                longitude.floatValue(),
                elevation,
                System.currentTimeMillis()
            ).getDeclination();
        }
        call.resolve(new JSObject().put("granted", true));
        running = listen();
        if (!running) {
            notifyListeners("problem", new JSObject().put("reason", "unavailable"));
        }
    }

    @PluginMethod
    public void stop(PluginCall call) {
        running = false;
        silence();
        call.resolve();
    }

    @Override
    protected void handleOnPause() {
        silence();
    }

    @Override
    protected void handleOnResume() {
        if (running) {
            listen();
        }
    }

    @Override
    protected void handleOnDestroy() {
        silence();
    }

    private boolean listen() {
        silence();
        return rotation != null && sensors.registerListener(this, rotation, PERIOD_US);
    }

    private void silence() {
        if (sensors != null) {
            sensors.unregisterListener(this);
        }
    }

    @Override
    public void onSensorChanged(SensorEvent event) {
        // The matrix turns the phone's axes into east, north and up. Its third column is the
        // direction of the screen; the camera looks the other way.
        SensorManager.getRotationMatrixFromVector(matrix, event.values);
        double azimuth = Math.toDegrees(Math.atan2(-matrix[2], -matrix[5])) + declinationDeg;
        double altitude = Math.toDegrees(Math.asin(Math.max(-1, Math.min(1, -matrix[8]))));
        boolean known = event.values.length > 4 && event.values[4] >= 0;
        JSObject pointing = new JSObject();
        pointing.put("azimuthDeg", (azimuth % 360 + 360) % 360);
        pointing.put("altitudeDeg", altitude);
        pointing.put("accuracyDeg", known ? Math.toDegrees(event.values[4]) : JSONObject.NULL);
        pointing.put("trueNorth", trueNorth);
        notifyListeners("pointing", pointing);
    }

    @Override
    public void onAccuracyChanged(Sensor sensor, int accuracy) {}
}
