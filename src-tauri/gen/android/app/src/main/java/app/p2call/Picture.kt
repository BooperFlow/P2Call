package app.p2call

import java.nio.ByteBuffer
import org.webrtc.VideoFrame

/** Кадр I420 без выравнивания строк. Массив переиспользуется, пока не сменится размер. */
internal class Picture {
    var data = ByteArray(0)
        private set
    var width = 0
        private set
    var height = 0
        private set

    /** Возвращает `false`, если кадр не удалось прочитать. */
    fun take(frame: VideoFrame): Boolean {
        val buffer = frame.buffer.toI420() ?: return false
        try {
            width = buffer.width
            height = buffer.height
            val (halfWidth, halfHeight) = (width + 1) / 2 to (height + 1) / 2
            val length = width * height + 2 * halfWidth * halfHeight
            if (data.size != length) data = ByteArray(length)
            var offset = copy(buffer.dataY, buffer.strideY, width, height, 0)
            offset = copy(buffer.dataU, buffer.strideU, halfWidth, halfHeight, offset)
            copy(buffer.dataV, buffer.strideV, halfWidth, halfHeight, offset)
        } finally {
            buffer.release()
        }
        return true
    }

    private fun copy(plane: ByteBuffer, stride: Int, width: Int, height: Int, start: Int): Int {
        val source = plane.duplicate()
        if (stride == width) {
            source.get(data, start, width * height)
        } else {
            for (row in 0 until height) {
                source.position(row * stride)
                source.get(data, start + row * width, width)
            }
        }
        return start + width * height
    }
}
