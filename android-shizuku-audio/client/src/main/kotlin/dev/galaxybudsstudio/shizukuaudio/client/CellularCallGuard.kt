package dev.galaxybudsstudio.shizukuaudio.client

import android.content.Context
import android.os.Build
import android.telephony.PhoneStateListener
import android.telephony.TelephonyCallback
import android.telephony.TelephonyManager
import android.util.Log
import dev.galaxybudsstudio.shizukuaudio.service.TelephonyCallStates

/**
 * Hard Cellular SIM Call Safety Guard (`PLAN.md` §1 & §3 Plane C2).
 *
 * - API 31+: Uses `TelephonyCallback.CallStateListener`.
 * - API 24–30: Falls back cleanly to `PhoneStateListener`.
 * - Immediately emits `CALL_STATE_OFFHOOK` so any active Shizuku `AudioPolicy` virtual mic is torn
 *   down and cellular uplink hands off directly to Galaxy Buds4 Pro onboard Super Clear Call.
 */
class CellularCallGuard(
    private val context: Context,
    private val onStateCallback: (Int) -> Unit
) {
    companion object {
        private const val TAG = "CellularCallGuard"
    }

    private val telephonyManager = context.getSystemService(Context.TELEPHONY_SERVICE) as? TelephonyManager
    private var api31Callback: Any? = null
    @Suppress("DEPRECATION")
    private var legacyListener: PhoneStateListener? = null
    private var registered = false

    fun start() {
        if (registered || telephonyManager == null) return
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                val cb = object : TelephonyCallback(), TelephonyCallback.CallStateListener {
                    override fun onCallStateChanged(state: Int) {
                        onStateCallback.invoke(normalizeCallState(state))
                    }
                }
                telephonyManager.registerTelephonyCallback(context.mainExecutor, cb)
                api31Callback = cb
                registered = true
            } else {
                @Suppress("DEPRECATION")
                val listener = object : PhoneStateListener() {
                    @Deprecated("Deprecated in Java")
                    override fun onCallStateChanged(state: Int, phoneNumber: String?) {
                        onStateCallback.invoke(normalizeCallState(state))
                    }
                }
                @Suppress("DEPRECATION")
                telephonyManager.listen(listener, PhoneStateListener.LISTEN_CALL_STATE)
                legacyListener = listener
                registered = true
            }
        } catch (se: SecurityException) {
            Log.w(TAG, "READ_PHONE_STATE not granted; cellular guard deferred until permission granted: ${se.message}")
        } catch (t: Throwable) {
            Log.w(TAG, "Failed to register cellular call guard: ${t.message}")
        }
    }

    fun stop() {
        if (!registered || telephonyManager == null) return
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                (api31Callback as? TelephonyCallback)?.let {
                    telephonyManager.unregisterTelephonyCallback(it)
                }
                api31Callback = null
            } else {
                @Suppress("DEPRECATION")
                legacyListener?.let {
                    telephonyManager.listen(it, PhoneStateListener.LISTEN_NONE)
                }
                legacyListener = null
            }
        } catch (_: Throwable) {
        } finally {
            registered = false
        }
    }

    private fun normalizeCallState(state: Int): Int = when (state) {
        TelephonyManager.CALL_STATE_OFFHOOK -> TelephonyCallStates.CALL_STATE_OFFHOOK
        TelephonyManager.CALL_STATE_RINGING -> TelephonyCallStates.CALL_STATE_RINGING
        else -> TelephonyCallStates.CALL_STATE_IDLE
    }
}
