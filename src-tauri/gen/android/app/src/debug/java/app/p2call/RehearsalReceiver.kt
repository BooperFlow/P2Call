package app.p2call

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** `.github/check-android.sh` начинает и заканчивает вызов, у которого нет собеседника. */
class RehearsalReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.getBooleanExtra("on", false)) {
            Notifier.show("rehearsal", "Проверка", "Входящий звонок", true)
        } else {
            Notifier.hide("rehearsal")
        }
    }
}
