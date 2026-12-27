package app.p2call

import android.content.Context
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import io.github.pytgcalls.ConnectionState
import io.github.pytgcalls.NTgCalls
import io.github.pytgcalls.VideoRotation
import io.github.pytgcalls.media.AudioDescription
import io.github.pytgcalls.media.Format
import io.github.pytgcalls.media.MediaDescription
import io.github.pytgcalls.media.MediaSource
import io.github.pytgcalls.media.StreamDevice
import io.github.pytgcalls.media.StreamMode
import io.github.pytgcalls.media.StreamStatus
import io.github.pytgcalls.media.VideoDescription
import io.github.pytgcalls.models.Codec
import io.github.pytgcalls.models.Frame
import io.github.pytgcalls.models.FrameData
import io.github.pytgcalls.p2p.RTCServer
import org.json.JSONArray
import org.json.JSONObject
import org.webrtc.ContextUtils

/**
 * Прямые соединения со стороны Android. Методы вызывает Rust (`crates/calls/src/android.rs`) из
 * рабочих потоков; имена и сигнатуры здесь и там должны совпадать.
 */
object CallBridge {
    private const val SAMPLE_RATE = 48_000

    const val CONTROL_TOGGLE_MUTE = 0
    const val CONTROL_LEAVE = 1

    private const val SOURCE_REMOTE = 0
    private const val SOURCE_CAMERA = 1
    private const val SOURCE_SCREEN = 2

    private lateinit var app: Context

    /** Библиотека весит десятки мегабайт, поэтому поднимается только к первому звонку. */
    private val engine: NTgCalls by lazy {
        prepare()
        NTgCalls().also(::listen)
    }

    private val pcm = FrameData(0, VideoRotation.VIDEO_ROTATION_0, 0, 0, Codec.PCM, false)

    internal fun start(context: Context) {
        app = context.applicationContext
        nativeInit()
    }

    private fun prepare() = ContextUtils.initialize(app)

    private fun listen(calls: NTgCalls) {
        calls.onConnectionChange { link, info ->
            val state = when (info.state) {
                ConnectionState.CONNECTING -> 0
                ConnectionState.CONNECTED -> 1
                ConnectionState.FAILED, ConnectionState.TIMEOUT -> 2
                else -> 3
            }
            nativeConnection(link, state)
        }
        calls.onSignalingData { link, data -> nativeSignal(link, data) }
        calls.onRemoteSourceChange { link, source ->
            val active = source.state == StreamStatus.ACTIVE
            when (source.device) {
                StreamDevice.MICROPHONE -> nativeRemoteMuted(link, !active)
                StreamDevice.CAMERA, StreamDevice.SCREEN -> nativeRemoteVideo(link, active)
                else -> Unit
            }
        }
        calls.onFrames { link, mode, device, frames ->
            if (mode == StreamMode.PLAYBACK) deliver(link, device, frames)
        }
    }

    private fun deliver(link: Long, device: StreamDevice, frames: List<Frame>) {
        val sound = device == StreamDevice.MICROPHONE || device == StreamDevice.SPEAKER
        for (frame in frames) {
            val info = frame.frame_data
            if (sound) {
                if (info.codec == Codec.PCM) nativeAudio(link, frame.data)
                continue
            }
            val rotation = when (info.rotation) {
                VideoRotation.VIDEO_ROTATION_90 -> 90
                VideoRotation.VIDEO_ROTATION_180 -> 180
                VideoRotation.VIDEO_ROTATION_270 -> 270
                else -> 0
            }
            if (info.codec == Codec.I420) {
                nativeVideo(SOURCE_REMOTE, link, info.width, info.height, rotation, frame.data)
            } else {
                val plain = info.codec == Codec.H264 && rotation == 0
                val time = info.absolute_capture_timestamp_ms
                nativePacket(link, info.width, info.height, info.keyframe, plain, time, frame.data)
            }
        }
    }

    // ------------------------------------------------------------------ соединения

    /** `servers` — JSON-список адресов STUN и TURN; с `packed` чужое видео придёт сжатым. */
    @JvmStatic
    fun open(
        link: Long, key: ByteArray, outgoing: Boolean, direct: Boolean, servers: String,
        tracks: String, protocol: String, packed: Boolean,
    ) {
        engine.createP2pCall(link)
        try {
            engine.skipExchange(link, key, outgoing)
            setTracks(link, tracks)
            // Нулевой размер — кадры приходят в исходном разрешении.
            val picture = video(0, 0, 60, packed)
            val media = MediaDescription(audio(2, 64_000), null, picture, picture)
            engine.setStreamSources(link, StreamMode.PLAYBACK, media)
            val list = JSONArray(servers).objects().mapIndexed { index, server ->
                val username = server.text("username")
                RTCServer(
                    index + 1L, server.getString("ipv4"), server.getString("ipv6"),
                    server.getInt("port"), username, server.text("password"),
                    username != null, username == null, server.getBoolean("tcp"),
                )
            }
            engine.connectP2p(link, list, listOf(protocol), direct, null)
        } catch (error: Exception) {
            close(link)
            throw error
        }
    }

    private fun JSONObject.text(name: String) = if (isNull(name)) null else getString(name)

    @JvmStatic
    fun signal(link: Long, data: ByteArray) = engine.sendSignalingData(link, data)

    /** Соединения могло уже и не быть. */
    @JvmStatic
    fun close(link: Long) {
        runCatching { engine.stop(link) }
    }

    @JvmStatic
    fun setTracks(link: Long, tracks: String) {
        val json = JSONObject(tracks)
        val picture = json.optJSONObject("video")?.let {
            video(it.getInt("width"), it.getInt("height"), it.getInt("fps"))
        }
        val sound = audio(json.getInt("channels"), json.getInt("bitrate"))
        val media = MediaDescription(sound, null, picture, null)
        engine.setStreamSources(link, StreamMode.CAPTURE, media)
    }

    private fun audio(channels: Int, bitrate: Int) = AudioDescription(
        // Без явного формата библиотека считает внешний звук уже сжатым в Opus.
        MediaSource.EXTERNAL, SAMPLE_RATE, channels, "", true, bitrate, Format.PCM, null,
    )

    private fun video(width: Int, height: Int, fps: Int, packed: Boolean = false) = VideoDescription(
        // То же с видео: без формата она отдаёт чужие кадры сжатыми.
        MediaSource.EXTERNAL, width, height, fps, "", true, if (packed) null else Format.I420,
        null, null, null, true,
    )

    @JvmStatic
    fun setMuted(link: Long, muted: Boolean) {
        if (muted) engine.mute(link) else engine.unmute(link)
    }

    @JvmStatic
    fun sendAudio(link: Long, data: ByteArray) =
        engine.sendExternalFrame(link, StreamDevice.MICROPHONE, data, pcm)

    @JvmStatic
    fun sendVideo(
        link: Long, width: Int, height: Int, rotation: Int, time: Long, data: ByteArray,
    ) {
        val turn = when (rotation) {
            90 -> VideoRotation.VIDEO_ROTATION_90
            180 -> VideoRotation.VIDEO_ROTATION_180
            270 -> VideoRotation.VIDEO_ROTATION_270
            else -> VideoRotation.VIDEO_ROTATION_0
        }
        val info = FrameData(time, turn, width, height, Codec.I420, false)
        engine.sendExternalFrame(link, StreamDevice.CAMERA, data, info)
    }

    // ------------------------------------------------------------------ захват

    @JvmStatic
    fun startCapture(screen: Boolean, device: String, width: Int, height: Int, fps: Int) {
        prepareLibrary()
        if (screen) {
            ScreenShare.start(app, width, height, fps)
        } else {
            CameraShare.start(app, device, width, height, fps)
        }
    }

    /** Захвату нужна нативная часть WebRTC, а её загружает движок. */
    private fun prepareLibrary() {
        engine
    }

    @JvmStatic
    fun stopCapture(screen: Boolean) = if (screen) ScreenShare.stop() else CameraShare.stop()

    internal fun ownFrame(screen: Boolean, picture: Picture, rotation: Int) = nativeVideo(
        if (screen) SOURCE_SCREEN else SOURCE_CAMERA, 0,
        picture.width, picture.height, rotation, picture.data,
    )

    internal fun captureEnded(screen: Boolean) = nativeCaptureEnded(screen)

    @JvmStatic
    fun videoSources(): String {
        val manager = app.getSystemService(CameraManager::class.java)
        val cameras = JSONArray()
        // Передняя камера первой: в разговоре показывают обычно себя.
        val ids = manager.cameraIdList.sortedBy {
            facing(manager, it) != CameraCharacteristics.LENS_FACING_FRONT
        }
        for (id in ids) {
            val name = when (facing(manager, id)) {
                CameraCharacteristics.LENS_FACING_FRONT -> app.words(R.string.front_camera)
                CameraCharacteristics.LENS_FACING_BACK -> app.words(R.string.back_camera)
                else -> app.words(R.string.other_camera, id)
            }
            val twins = cameras.objects().count { it.getString("name").startsWith(name) }
            cameras.put(source(id, if (twins == 0) name else "$name ${twins + 1}"))
        }
        return JSONObject()
            .put("screens", JSONArray().put(source("screen", app.words(R.string.phone_screen))))
            .put("cameras", cameras)
            .toString()
    }

    private fun facing(manager: CameraManager, id: String) =
        manager.getCameraCharacteristics(id).get(CameraCharacteristics.LENS_FACING)

    private fun source(id: String, name: String) = JSONObject().put("id", id).put("name", name)

    // ------------------------------------------------------------------ телефон

    /** Состояние разговора для сервиса и уведомления; `null` — разговор окончен. */
    @JvmStatic
    fun setCallState(state: String?) = CallService.update(app, state?.let(::JSONObject))

    @JvmStatic
    fun requestPermission(kind: String): Boolean = Prompts.request(app, kind)

    @JvmStatic
    fun seal(text: String): String = Vault.seal(text)

    @JvmStatic
    fun unseal(token: String): String = Vault.unseal(token)

    @JvmStatic
    fun isMetered(): Boolean = Updater.isMetered(app)

    @JvmStatic
    fun fetchText(url: String): String = Updater.fetchText(url)

    @JvmStatic
    fun downloadUpdate(url: String): String = Updater.download(app, url)

    @JvmStatic
    fun installUpdate(path: String?) = Updater.install(app, checkNotNull(path))

    /** Кнопки уведомления. */
    internal fun control(action: Int) = nativeControl(action)

    @JvmStatic
    private external fun nativeInit()

    @JvmStatic
    private external fun nativeConnection(link: Long, state: Int)

    @JvmStatic
    private external fun nativeSignal(link: Long, data: ByteArray)

    @JvmStatic
    private external fun nativeRemoteMuted(link: Long, muted: Boolean)

    @JvmStatic
    private external fun nativeRemoteVideo(link: Long, active: Boolean)

    @JvmStatic
    private external fun nativeAudio(link: Long, data: ByteArray)

    @JvmStatic
    private external fun nativeVideo(
        source: Int, link: Long, width: Int, height: Int, rotation: Int, data: ByteArray,
    )

    @JvmStatic
    private external fun nativePacket(
        link: Long, width: Int, height: Int, key: Boolean, plain: Boolean, time: Long,
        data: ByteArray,
    )

    @JvmStatic
    private external fun nativeCaptureEnded(screen: Boolean)

    @JvmStatic
    private external fun nativeControl(action: Int)
}

internal fun JSONArray.objects(): List<JSONObject> = List(length()) { getJSONObject(it) }
