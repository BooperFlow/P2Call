package app.p2call

import android.app.Application

class P2CallApp : Application() {
    override fun onCreate() {
        super.onCreate()
        // Rust обращается к мостам сразу после старта, поэтому они готовы раньше окна.
        System.loadLibrary("p2call_lib")
        CallBridge.start(this)
        AudioBridge.start(this)
        Files.start(this)
        Notifier.start(this)
    }
}
