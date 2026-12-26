package app.p2call

import android.Manifest
import android.app.Activity
import android.app.KeyguardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.view.View
import android.view.WindowManager
import android.widget.TextView
import java.lang.ref.WeakReference

/**
 * Входящий вызов на весь экран, в том числе поверх блокировки. Окно отдельное, чтобы на
 * заблокированном телефоне было видно только имя звонящего, а не переписка.
 */
class RingActivity : Activity() {
    private var answered = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O_MR1) {
            setShowWhenLocked(true)
            setTurnScreenOn(true)
        } else {
            @Suppress("DEPRECATION")
            window.addFlags(
                WindowManager.LayoutParams.FLAG_SHOW_WHEN_LOCKED or
                    WindowManager.LayoutParams.FLAG_TURN_SCREEN_ON,
            )
        }
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        setContentView(R.layout.ring)
        current = WeakReference(this)
        show(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        show(intent)
    }

    private fun show(intent: Intent) {
        val key = intent.getStringExtra(EXTRA_KEY)
        // Вызов мог кончиться, пока система открывала окно.
        if (key == null || !Notifier.isRinging(key)) return finish()
        answered = false
        val name = intent.getStringExtra(EXTRA_NAME).orEmpty()
        text(R.id.ring_name).text = name
        text(R.id.ring_face).text = name.take(1).uppercase()
        text(R.id.ring_about).setText(words(R.string.ring_about))
        text(R.id.ring_accept).setText(words(R.string.ring_accept))
        findViewById<View>(R.id.ring_accept).visibility = View.VISIBLE
        findViewById<View>(R.id.ring_accept).setOnClickListener { accept(key) }
        text(R.id.ring_decline).setText(words(R.string.ring_decline))
        findViewById<View>(R.id.ring_decline).setOnClickListener {
            if (answered) CallBridge.control(CallBridge.CONTROL_LEAVE) else Notifier.decline(key) {}
            finish()
        }
        if (intent.getBooleanExtra(EXTRA_ACCEPT, false)) accept(key)
    }

    private fun text(id: Int): TextView = findViewById(id)

    private fun accept(key: String) {
        if (answered) return
        val locked = getSystemService(KeyguardManager::class.java).isKeyguardLocked
        val heard = Prompts.granted(this, Manifest.permission.RECORD_AUDIO)
        if (locked && heard) {
            // Говорить можно и не разблокируя телефон.
            answered = true
            Notifier.accept(key)
            text(R.id.ring_about).setText(words(R.string.ring_talking))
            text(R.id.ring_decline).setText(words(R.string.ring_hang_up))
            findViewById<View>(R.id.ring_accept).visibility = View.GONE
        } else {
            // Разрешения и переписка — дело главного окна; система сама попросит разблокировать.
            startActivity(Notifier.acceptIntent(this, key))
            finish()
        }
    }

    override fun onDestroy() {
        if (current?.get() === this) current = null
        super.onDestroy()
    }

    companion object {
        private const val EXTRA_KEY = "key"
        private const val EXTRA_NAME = "name"
        private const val EXTRA_ACCEPT = "accept"
        private var current: WeakReference<RingActivity>? = null

        internal fun intent(context: Context, key: String, name: String, accept: Boolean): Intent =
            Intent(context, RingActivity::class.java)
                .setAction("app.p2call.${if (accept) "ANSWER" else "RING"}")
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_NO_USER_ACTION)
                .putExtra(EXTRA_KEY, key)
                .putExtra(EXTRA_NAME, name)
                .putExtra(EXTRA_ACCEPT, accept)

        /** Звонить перестали: ответили здесь или на другом устройстве, отменили, не дождались. */
        internal fun ringEnded() = mainThread.post {
            current?.get()?.let { if (!it.answered) it.finish() }
        }

        /** Разговор окончен. */
        internal fun callEnded() = mainThread.post {
            current?.get()?.let { if (it.answered) it.finish() }
        }
    }
}
