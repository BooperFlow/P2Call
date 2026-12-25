package app.p2call

import android.content.Context
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import org.webrtc.Camera2Enumerator
import org.webrtc.CameraVideoCapturer
import org.webrtc.CapturerObserver
import org.webrtc.EglBase
import org.webrtc.SurfaceTextureHelper
import org.webrtc.VideoFrame

/** Камера включается один раз, сколько бы человек её ни смотрело: кадры раздаёт Rust. */
internal object CameraShare {
    private const val START_SECONDS = 10L

    private class Session(
        val egl: EglBase,
        val helper: SurfaceTextureHelper,
        val capturer: CameraVideoCapturer,
    )

    private var session: Session? = null

    @Synchronized
    fun start(context: Context, id: String, width: Int, height: Int, fps: Int) {
        stop()
        val started = CompletableFuture<Unit>()
        val egl = EglBase.create(null, EglBase.CONFIG_PIXEL_BUFFER)
        val helper = SurfaceTextureHelper.create("camera", egl.eglBaseContext)
        val events = object : CameraVideoCapturer.CameraEventsHandler {
            override fun onCameraError(reason: String) = lost(reason)
            override fun onCameraDisconnected() = lost("камеру заняло другое приложение")
            override fun onCameraFreezed(reason: String) = lost(reason)
            override fun onCameraOpening(name: String) = Unit
            override fun onFirstFrameAvailable() = Unit
            override fun onCameraClosed() = Unit

            private fun lost(reason: String) {
                val early = started.completeExceptionally(IllegalStateException(reason))
                // Уже работала и пропала — об этом должен узнать разговор.
                if (!early) CallBridge.captureEnded(false)
            }
        }
        val picture = Picture()
        val frames = object : CapturerObserver {
            override fun onCapturerStarted(success: Boolean) {
                if (success) started.complete(Unit)
                else started.completeExceptionally(IllegalStateException("камера не включилась"))
            }

            override fun onCapturerStopped() = Unit

            override fun onFrameCaptured(frame: VideoFrame) {
                if (picture.take(frame)) CallBridge.ownFrame(false, picture, frame.rotation)
            }
        }
        val capturer = Camera2Enumerator(context).createCapturer(id, events)
        session = Session(egl, helper, capturer)
        CallService.setCamera(true)
        try {
            capturer.initialize(helper, context, frames)
            capturer.startCapture(width, height, fps)
            started.get(START_SECONDS, TimeUnit.SECONDS)
        } catch (error: Exception) {
            stop()
            throw error
        }
    }

    @Synchronized
    fun stop() {
        session?.run {
            session = null
            runCatching { capturer.stopCapture() }
            capturer.dispose()
            helper.dispose()
            egl.release()
            CallService.setCamera(false)
        }
    }
}
