package app.p2call

import android.annotation.SuppressLint
import android.content.Context
import android.content.Intent
import android.media.AudioAttributes
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioPlaybackCaptureConfiguration
import android.media.AudioPlaybackConfiguration
import android.media.AudioRecord
import android.media.AudioTrack
import android.media.MediaRecorder
import android.os.Build
import android.os.PowerManager
import android.os.Process
import android.os.SystemClock
import android.util.Log
import android.widget.Toast
import androidx.annotation.RequiresApi
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.ConcurrentHashMap
import org.json.JSONArray
import org.json.JSONObject

/**
 * Звук Android: список устройств, маршрут разговора и потоки. Обработку голоса и сведение
 * делает Rust (`crates/audio/src/android.rs`), сюда он приходит кадрами по 10 мс.
 *
 * Аудиофокус намеренно не запрашивается: P2Call нужен рядом с игрой или музыкой, а фокус
 * заставил бы их замолчать.
 */
object AudioBridge {
    private const val TAG = "P2Call.Audio"
    private const val RATE = 48_000
    private const val FRAME = RATE / 100
    private const val ALL_APPS = "app-audio"
    private const val ONE_APP = "app:"

    private lateinit var app: Context
    private lateinit var manager: AudioManager
    private val streams = ConcurrentHashMap<Long, Stream>()

    private var chosenInput: AudioDeviceInfo? = null
    @Volatile
    private var chosenOutput: AudioDeviceInfo? = null
    private var routed = false
    private var earLock: PowerManager.WakeLock? = null

    internal fun start(context: Context) {
        app = context.applicationContext
        manager = app.getSystemService(AudioManager::class.java)
        nativeInit()
        val changes = object : AudioDeviceCallback() {
            override fun onAudioDevicesAdded(added: Array<out AudioDeviceInfo>) =
                nativeDevicesChanged()

            override fun onAudioDevicesRemoved(removed: Array<out AudioDeviceInfo>) =
                nativeDevicesChanged()
        }
        manager.registerAudioDeviceCallback(changes, mainThread)
    }

    // -------------------------------------------------------------- устройства

    private val AudioDeviceInfo.isWireless: Boolean
        get() = type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO ||
            type == AudioDeviceInfo.TYPE_BLE_HEADSET || type == AudioDeviceInfo.TYPE_HEARING_AID

    private val AudioDeviceInfo.isUsb: Boolean
        get() = type == AudioDeviceInfo.TYPE_USB_HEADSET ||
            type == AudioDeviceInfo.TYPE_USB_DEVICE || type == AudioDeviceInfo.TYPE_USB_ACCESSORY

    private val AudioDeviceInfo.isWired: Boolean
        get() = type == AudioDeviceInfo.TYPE_WIRED_HEADSET ||
            type == AudioDeviceInfo.TYPE_WIRED_HEADPHONES

    private val AudioDeviceInfo.isMusicOnly: Boolean
        get() = type == AudioDeviceInfo.TYPE_BLUETOOTH_A2DP

    /** Номера устройств меняются при каждом подключении, а тип и имя — нет. */
    private val AudioDeviceInfo.key: String
        get() = "$type:$productName"

    private val AudioDeviceInfo.label: String
        get() = when (type) {
            AudioDeviceInfo.TYPE_BUILTIN_SPEAKER -> app.words(R.string.phone_speaker)
            AudioDeviceInfo.TYPE_BUILTIN_EARPIECE -> app.words(R.string.phone_earpiece)
            AudioDeviceInfo.TYPE_BUILTIN_MIC -> app.words(R.string.phone_microphone)
            AudioDeviceInfo.TYPE_WIRED_HEADSET -> app.words(R.string.wired_headset)
            AudioDeviceInfo.TYPE_WIRED_HEADPHONES -> app.words(R.string.wired_headphones)
            AudioDeviceInfo.TYPE_HDMI -> app.words(R.string.hdmi)
            AudioDeviceInfo.TYPE_BLUETOOTH_A2DP ->
                app.words(R.string.music_quality, productName)
            else -> if (isUsb) app.words(R.string.usb_device, productName) else "$productName"
        }

    /** Чем привычнее устройство для разговора, тем раньше оно в списке. */
    private val AudioDeviceInfo.rank: Int
        get() = when {
            isWireless -> 0
            isUsb -> 1
            isWired -> 2
            type == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER -> 3
            type == AudioDeviceInfo.TYPE_BUILTIN_MIC -> 3
            else -> 4
        }

    private fun outputs(): List<AudioDeviceInfo> {
        val all = manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS).toList()
        val forCalls = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            manager.availableCommunicationDevices
        } else {
            all.filter {
                it.isWireless || it.isUsb || it.isWired ||
                    it.type == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER ||
                    it.type == AudioDeviceInfo.TYPE_BUILTIN_EARPIECE
            }
        }
        val extra = all.filter { it.isMusicOnly || it.type == AudioDeviceInfo.TYPE_HDMI }
        return (forCalls + extra).distinctBy { it.key }.sortedBy { it.rank }
    }

    private fun inputs(): List<AudioDeviceInfo> =
        manager.getDevices(AudioManager.GET_DEVICES_INPUTS)
            .filter {
                it.isWireless || it.isUsb || it.isWired ||
                    it.type == AudioDeviceInfo.TYPE_BUILTIN_MIC
            }
            .distinctBy { it.key }
            .sortedBy { it.rank }

    private fun List<AudioDeviceInfo>.named(id: String?) =
        firstOrNull { it.key == id } ?: firstOrNull()

    @JvmStatic
    fun devices(): String {
        fun list(devices: List<AudioDeviceInfo>) = JSONArray().apply {
            devices.forEachIndexed { index, device ->
                put(entry(device.key, device.label, index == 0))
            }
        }
        return JSONObject()
            .put("inputs", list(inputs()))
            .put("outputs", list(outputs()))
            .toString()
    }

    /** Куда можно отправить разговор и куда он идёт сейчас: для кнопки в самом разговоре. */
    @JvmStatic
    fun routes(): String {
        val now = chosenOutput?.key?.takeIf { streams.values.any { stream -> stream is Playing } }
        return JSONArray().apply {
            outputs().forEach {
                val kind = when {
                    it.type == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER -> "speaker"
                    it.type == AudioDeviceInfo.TYPE_BUILTIN_EARPIECE -> "earpiece"
                    it.isWireless || it.isMusicOnly -> "wireless"
                    it.type == AudioDeviceInfo.TYPE_HDMI -> "screen"
                    else -> "headset"
                }
                put(
                    JSONObject().put("id", it.key).put("name", it.label).put("kind", kind)
                        .put("active", it.key == now),
                )
            }
        }.toString()
    }

    /** Весь звук телефона и отдельно каждое приложение со значком. */
    @JvmStatic
    fun sounds(): String {
        val all = JSONArray()
        // Записывать звук других приложений Android умеет с десятой версии.
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return all.toString()
        all.put(entry(ALL_APPS, app.words(R.string.app_audio), true))
        val packages = app.packageManager
        val page = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
        packages.queryIntentActivities(page, 0)
            .map { it.activityInfo.applicationInfo }
            .distinctBy { it.packageName }
            .filter { it.packageName != app.packageName }
            .map { it.packageName to packages.getApplicationLabel(it).toString() }
            .sortedBy { it.second.lowercase() }
            .forEach { (name, label) -> all.put(entry(ONE_APP + name, label, false)) }
        return all.toString()
    }

    private fun entry(id: String, name: String, isDefault: Boolean) =
        JSONObject().put("id", id).put("name", name).put("is_default", isDefault)

    // ----------------------------------------------------------------- маршрут

    /** Направляет разговор в выбранное устройство. Bluetooth включает и свой микрофон. */
    @Synchronized
    private fun route() {
        val output = chosenOutput
        val input = chosenInput
        if (streams.values.none { it.partOfTalk }) return unroute()
        routed = true
        // Музыкальный профиль Bluetooth живёт только вне режима разговора.
        val music = output != null && (output.isMusicOnly || output.type == AudioDeviceInfo.TYPE_HDMI)
        manager.mode = if (music) AudioManager.MODE_NORMAL else AudioManager.MODE_IN_COMMUNICATION
        val target = when {
            music -> null
            input != null && input.isWireless -> input
            else -> output
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            routeModern(target)
        } else {
            routeLegacy(target)
        }
        holdToEar(target?.type == AudioDeviceInfo.TYPE_BUILTIN_EARPIECE)
    }

    @RequiresApi(Build.VERSION_CODES.S)
    private fun routeModern(target: AudioDeviceInfo?) {
        // Микрофон гарнитуры — другой номер, чем её наушники, поэтому ищем пару по имени.
        val device = target?.let { wanted ->
            val options = manager.availableCommunicationDevices
            options.firstOrNull { it.id == wanted.id }
                ?: options.firstOrNull { it.key == wanted.key }
        }
        if (device == null) {
            manager.clearCommunicationDevice()
        } else if (manager.communicationDevice?.id != device.id) {
            val accepted = manager.setCommunicationDevice(device)
            if (!accepted) Log.w(TAG, "система не дала выбрать ${device.key}")
        }
    }

    @Suppress("DEPRECATION")
    private fun routeLegacy(target: AudioDeviceInfo?) {
        val wireless = target?.isWireless == true
        if (wireless && !manager.isBluetoothScoOn) {
            manager.startBluetoothSco()
            manager.isBluetoothScoOn = true
        } else if (!wireless && manager.isBluetoothScoOn) {
            manager.isBluetoothScoOn = false
            manager.stopBluetoothSco()
        }
        manager.isSpeakerphoneOn = target?.type == AudioDeviceInfo.TYPE_BUILTIN_SPEAKER
    }

    private fun unroute() {
        holdToEar(false)
        if (!routed) return
        routed = false
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            manager.clearCommunicationDevice()
        } else {
            routeLegacy(null)
        }
        manager.mode = AudioManager.MODE_NORMAL
    }

    /** У уха экран гаснет, чтобы щека не нажимала кнопки. */
    @SuppressLint("WakelockTimeout")
    private fun holdToEar(active: Boolean) {
        if (!active) {
            earLock?.release()
            earLock = null
            return
        }
        if (earLock != null) return
        val power = app.getSystemService(PowerManager::class.java)
        val level = PowerManager.PROXIMITY_SCREEN_OFF_WAKE_LOCK
        if (power.isWakeLockLevelSupported(level)) {
            earLock = power.newWakeLock(level, "P2Call:ear").apply { acquire() }
        }
    }

    // ------------------------------------------------------------------ потоки

    private abstract class Stream(val handle: Long, name: String, val partOfTalk: Boolean) {
        @Volatile
        protected var running = true

        /** Прямой буфер: Rust читает и пишет его без копирования через кучу Java. */
        protected fun buffer(channels: Int): ByteBuffer =
            ByteBuffer.allocateDirect(FRAME * channels * 2).order(ByteOrder.nativeOrder())

        private val thread = Thread({
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
            try {
                work()
            } catch (error: Exception) {
                if (running) {
                    Log.w(TAG, "$name: $error")
                    nativeFailed(handle)
                }
            }
        }, name)

        fun begin() = thread.start()

        /** Возвращается, только когда поток больше не обратится в Rust. */
        fun close() {
            running = false
            interrupt()
            thread.join()
            release()
        }

        protected abstract fun work()
        protected abstract fun interrupt()
        protected abstract fun release()
    }

    private class Recording(
        handle: Long,
        name: String,
        partOfTalk: Boolean,
        private val record: AudioRecord,
        private val channels: Int,
    ) : Stream(handle, name, partOfTalk) {
        override fun work() {
            val buffer = buffer(channels)
            while (running) {
                val read = record.read(buffer, buffer.capacity())
                if (read < 0) throw IOException("устройство ввода пропало ($read)")
                if (read > 0) nativeCaptured(handle, buffer, read / 2)
            }
        }

        override fun interrupt() {
            runCatching { record.stop() }
        }

        override fun release() = record.release()
    }

    private class Playing(handle: Long, private val track: AudioTrack) :
        Stream(handle, "p2call-output", true) {
        override fun work() {
            val buffer = buffer(2)
            var underruns = track.underrunCount
            while (running) {
                nativeRender(handle, buffer, buffer.capacity() / 2)
                buffer.clear()
                while (running && buffer.hasRemaining()) {
                    val written =
                        track.write(buffer, buffer.remaining(), AudioTrack.WRITE_BLOCKING)
                    if (written < 0) throw IOException("устройство вывода пропало ($written)")
                }
                // Начинаем с самой короткой задержки и добавляем запас, только если звук рвётся.
                val now = track.underrunCount
                if (now > underruns) {
                    underruns = now
                    track.bufferSizeInFrames = track.bufferSizeInFrames + FRAME
                }
            }
        }

        override fun interrupt() {
            runCatching { track.pause() }
        }

        override fun release() = track.release()
    }

    private fun add(stream: Stream) {
        streams[stream.handle] = stream
        route()
        stream.begin()
    }

    /**
     * `natural` — без обработки телефона: пресет сам просит чистый звук.
     * Возвращает ключ устройства, которое открылось.
     */
    @JvmStatic
    @SuppressLint("MissingPermission")
    fun openMicrophone(handle: Long, id: String?, natural: Boolean): String {
        val device = inputs().named(id) ?: throw IOException("микрофон не найден")
        val clean = manager.getProperty(AudioManager.PROPERTY_SUPPORT_AUDIO_SOURCE_UNPROCESSED)
        val source = when {
            !natural -> MediaRecorder.AudioSource.VOICE_COMMUNICATION
            clean == "true" -> MediaRecorder.AudioSource.UNPROCESSED
            else -> MediaRecorder.AudioSource.VOICE_RECOGNITION
        }
        // Микрофон «по умолчанию» идёт за маршрутом разговора, а не ведёт его за собой.
        chosenInput = device.takeIf { id != null }
        val record = AudioRecord.Builder()
            .setAudioSource(source)
            .setAudioFormat(format(AudioFormat.CHANNEL_IN_MONO))
            .setBufferSizeInBytes(recordBuffer(AudioFormat.CHANNEL_IN_MONO))
            .build()
        if (id != null) record.preferredDevice = device
        startRecording(record) { add(Recording(handle, "p2call-microphone", true, record, 1)) }
        return device.key
    }

    /** Звук всех приложений или одного, [id] — из [sounds]. Нужно разрешение на показ экрана. */
    @JvmStatic
    @SuppressLint("MissingPermission")
    fun openAppAudio(handle: Long, id: String) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            throw IOException("звук приложений доступен с Android 10")
        }
        val projection = ScreenShare.projection ?: throw IOException("показ экрана не идёт")
        val rules = AudioPlaybackCaptureConfiguration.Builder(projection)
            .addMatchingUsage(AudioAttributes.USAGE_MEDIA)
            .addMatchingUsage(AudioAttributes.USAGE_GAME)
            .addMatchingUsage(AudioAttributes.USAGE_UNKNOWN)
        if (id.startsWith(ONE_APP)) {
            val name = id.removePrefix(ONE_APP)
            rules.addMatchingUid(app.packageManager.getApplicationInfo(name, 0).uid)
        } else {
            // Голоса из самого канала зрители и так слышат.
            rules.excludeUid(Process.myUid())
        }
        val record = AudioRecord.Builder()
            .setAudioFormat(format(AudioFormat.CHANNEL_IN_STEREO))
            .setBufferSizeInBytes(recordBuffer(AudioFormat.CHANNEL_IN_STEREO))
            .setAudioPlaybackCaptureConfig(rules.build())
            .build()
        startRecording(record) { add(Recording(handle, "p2call-app-audio", false, record, 2)) }
        manager.registerAudioPlaybackCallback(Silence, mainThread)
        mainThread.post { Silence.look(manager.activePlaybackConfigurations) }
    }

    /**
     * Приложение вправе запретить записывать свой звук, и тогда система отдаёт вместо него тишину.
     * Так делают, например, браузеры. Обойти запрет нельзя, но стример должен о нём узнать.
     */
    @RequiresApi(Build.VERSION_CODES.Q)
    private object Silence : AudioManager.AudioPlaybackCallback() {
        /** Короткие звуки интерфейса не считаются. */
        private const val PATIENCE_MS = 1_500L
        private const val AGAIN_MS = 60_000L

        private var toldAt = 0L
        private var waiting = false
        private val tell = Runnable {
            waiting = false
            toldAt = SystemClock.elapsedRealtime()
            Toast.makeText(app, app.words(R.string.silent_app), Toast.LENGTH_LONG).show()
        }

        override fun onPlaybackConfigChanged(playing: List<AudioPlaybackConfiguration>) =
            look(playing)

        fun look(playing: List<AudioPlaybackConfiguration>) {
            val sounds = playing.map { it.audioAttributes }.filter {
                it.usage == AudioAttributes.USAGE_MEDIA ||
                    it.usage == AudioAttributes.USAGE_GAME ||
                    it.usage == AudioAttributes.USAGE_UNKNOWN
            }
            val (open, closed) = sounds.partition {
                it.allowedCapturePolicy == AudioAttributes.ALLOW_CAPTURE_BY_ALL
            }
            // Разговор в наушниках тоже числится музыкой, но это наш собственный звук.
            val heard = open.any { it.contentType != AudioAttributes.CONTENT_TYPE_SPEECH }
            val silent = closed.isNotEmpty() && !heard
            if (silent == waiting) return
            if (!silent) return forget()
            if (toldAt != 0L && SystemClock.elapsedRealtime() - toldAt < AGAIN_MS) return
            waiting = true
            mainThread.postDelayed(tell, PATIENCE_MS)
        }

        fun forget() {
            waiting = false
            mainThread.removeCallbacks(tell)
        }

        fun stop() {
            manager.unregisterAudioPlaybackCallback(this)
            mainThread.post {
                forget()
                toldAt = 0
            }
        }
    }

    private inline fun startRecording(record: AudioRecord, started: () -> Unit) {
        try {
            record.startRecording()
            if (record.recordingState != AudioRecord.RECORDSTATE_RECORDING) {
                throw IOException("микрофон занят другим приложением")
            }
            started()
        } catch (error: Exception) {
            record.release()
            throw error
        }
    }

    @JvmStatic
    fun openOutput(handle: Long, id: String?): String {
        val device = outputs().named(id) ?: throw IOException("динамики не найдены")
        chosenOutput = device
        val music = device.isMusicOnly || device.type == AudioDeviceInfo.TYPE_HDMI
        val attributes = AudioAttributes.Builder()
            .setUsage(
                if (music) {
                    AudioAttributes.USAGE_MEDIA
                } else {
                    AudioAttributes.USAGE_VOICE_COMMUNICATION
                },
            )
            .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
            .build()
        val least = AudioTrack.getMinBufferSize(
            RATE, AudioFormat.CHANNEL_OUT_STEREO, AudioFormat.ENCODING_PCM_16BIT,
        )
        val track = AudioTrack.Builder()
            .setAudioAttributes(attributes)
            .setAudioFormat(format(AudioFormat.CHANNEL_OUT_STEREO))
            // Место с запасом; сколько из него занято, решает [Playing].
            .setBufferSizeInBytes(maxOf(least, FRAME * 4) * 4)
            .setTransferMode(AudioTrack.MODE_STREAM)
            .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
            .build()
        try {
            track.bufferSizeInFrames = maxOf(least / 4, FRAME * 2)
            if (id != null) track.preferredDevice = device
            track.play()
            add(Playing(handle, track))
        } catch (error: Exception) {
            track.release()
            throw error
        }
        return device.key
    }

    @JvmStatic
    fun close(handle: Long) {
        val stream = streams.remove(handle)
        stream?.close()
        if (stream?.partOfTalk == false) Silence.stop()
        route()
    }

    private fun format(channels: Int): AudioFormat = AudioFormat.Builder()
        .setSampleRate(RATE)
        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
        .setChannelMask(channels)
        .build()

    private fun recordBuffer(channels: Int) =
        AudioRecord.getMinBufferSize(RATE, channels, AudioFormat.ENCODING_PCM_16BIT) * 2

    @JvmStatic
    private external fun nativeInit()

    @JvmStatic
    private external fun nativeDevicesChanged()

    @JvmStatic
    private external fun nativeCaptured(handle: Long, buffer: ByteBuffer, samples: Int)

    @JvmStatic
    private external fun nativeRender(handle: Long, buffer: ByteBuffer, samples: Int)

    @JvmStatic
    private external fun nativeFailed(handle: Long)
}
