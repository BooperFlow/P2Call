package app.p2call

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.ColorFilter
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.drawable.Drawable
import androidx.core.content.edit
import androidx.core.graphics.ColorUtils

/**
 * Фон окна под полосами системы. Страница занимает место между ними, а здесь цвет продолжается
 * туда, где стоят часы и кнопки: сверху и снизу он может быть разным.
 *
 * Цвета запоминаются: окно открывается раньше страницы.
 */
internal class Edges(val top: Int, private val bottom: Int) : Drawable() {
    private val paint = Paint()

    val lightTop get() = light(top)
    val lightBottom get() = light(bottom)

    override fun draw(canvas: Canvas) {
        val middle = bounds.exactCenterY()
        val (left, right) = bounds.left.toFloat() to bounds.right.toFloat()
        paint.color = top
        canvas.drawRect(left, bounds.top.toFloat(), right, middle, paint)
        paint.color = bottom
        canvas.drawRect(left, middle, right, bounds.bottom.toFloat(), paint)
    }

    /** Чёрные значки на этом цвете виднее белых. */
    private fun light(color: Int) =
        ColorUtils.calculateContrast(Color.BLACK, color) > ColorUtils.calculateContrast(Color.WHITE, color)

    override fun setAlpha(alpha: Int) = Unit
    override fun setColorFilter(filter: ColorFilter?) = Unit

    @Deprecated("Deprecated in Java")
    override fun getOpacity() = PixelFormat.OPAQUE

    companion object {
        private const val STORE = "edges"
        private const val TOP = "top"
        private const val BOTTOM = "bottom"

        private fun store(context: Context) =
            context.getSharedPreferences(STORE, Context.MODE_PRIVATE)

        /** Какими они были в прошлый раз, а в самый первый — цвета обычной темы. */
        fun last(context: Context): Edges {
            val usual = context.getColor(R.color.background)
            val store = store(context)
            return Edges(store.getInt(TOP, usual), store.getInt(BOTTOM, usual))
        }

        fun remember(context: Context, top: Int, bottom: Int) {
            store(context).edit { putInt(TOP, top).putInt(BOTTOM, bottom) }
            MainActivity.current?.get()?.dress(Edges(top, bottom))
        }
    }
}
