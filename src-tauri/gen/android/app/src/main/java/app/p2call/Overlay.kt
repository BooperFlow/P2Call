package app.p2call

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapShader
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.PixelFormat
import android.graphics.Shader
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.provider.Settings
import android.text.TextUtils
import android.util.Log
import android.view.Gravity
import android.view.View
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowManager
import android.view.WindowManager.LayoutParams
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject

/**
 * Кто в разговоре и кто говорит — поверх игр и других программ. Что рисовать, решает Rust
 * (`overlay.rs`). Всё — в главном потоке.
 */
internal object Overlay {
    private const val TAG = "P2Call.Overlay"

    /** «база/человек/время» → аватарка. */
    val faces = HashMap<String, Bitmap>()

    private var list: LinearLayout? = null

    fun show(app: Context, scene: JSONObject?) {
        if (scene == null || !Settings.canDrawOverlays(app)) {
            list?.let { runCatching { manager(app).removeView(it) } }
            list = null
            if (scene == null) faces.clear()
            return
        }
        val place = place(app, scene.getString("corner"))
        val view = list ?: LinearLayout(app).apply { orientation = LinearLayout.VERTICAL }
        fill(app, view, scene, place.gravity)
        try {
            if (list == null) manager(app).addView(view, place) else manager(app).updateViewLayout(view, place)
            list = view
        } catch (error: RuntimeException) {
            // Разрешение забрали или система занята: разговору это мешать не должно.
            Log.w(TAG, "оверлей не показался: $error")
        }
    }

    private fun manager(app: Context) = app.getSystemService(WindowManager::class.java)

    private fun place(app: Context, corner: String): LayoutParams {
        val flags = LayoutParams.FLAG_NOT_FOCUSABLE or LayoutParams.FLAG_NOT_TOUCHABLE or
            LayoutParams.FLAG_LAYOUT_NO_LIMITS
        val place = LayoutParams(WRAP_CONTENT, WRAP_CONTENT, LayoutParams.TYPE_APPLICATION_OVERLAY, flags, PixelFormat.TRANSLUCENT)
        val side = if (corner.endsWith("right")) Gravity.END else Gravity.START
        place.gravity = side or if (corner.startsWith("bottom")) Gravity.BOTTOM else Gravity.TOP
        place.x = app.dp(12)
        place.y = app.dp(40)
        // Сквозь окно плотнее этого Android 12 и новее нажатия дальше не пускает.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) place.alpha = 0.8f
        place.title = "P2Call"
        return place
    }

    private fun fill(app: Context, list: LinearLayout, scene: JSONObject, gravity: Int) {
        val colors = scene.getJSONObject("paint")
        val color = { name: String -> Color.parseColor(colors.getString(name)) }
        list.removeAllViews()
        list.gravity = gravity and Gravity.RELATIVE_HORIZONTAL_GRAVITY_MASK
        val rows = scene.getJSONArray("rows")
        for (index in 0 until rows.length()) {
            val row = rows.getJSONObject(index)
            val line = line(app, color("back"), 4)
            val key = if (row.isNull("face")) null else "${row.getString("base")}/${row.getString("id")}/${row.getLong("face")}"
            val tint = Color.parseColor(colors.getJSONArray("faces").getString(row.getInt("tint")))
            val ring = if (row.getBoolean("speaking")) color("ring") else Color.TRANSPARENT
            line.addView(Face(app, key?.let(faces::get), row.getString("letter"), tint, color("letter"), ring), app.dp(30), app.dp(30))
            line.addView(words(app, row.getString("name"), color("text")).apply { setPadding(app.dp(8), 0, 0, 0) })
            if (row.getBoolean("muted")) {
                val icon = ImageView(app)
                icon.setImageResource(R.drawable.ic_mic_off)
                icon.setColorFilter(color("icon"))
                line.addView(icon, LinearLayout.LayoutParams(app.dp(16), app.dp(16)).apply { marginStart = app.dp(6) })
            }
            if (row.getBoolean("live")) {
                val dot = View(app)
                dot.background = GradientDrawable().apply { shape = GradientDrawable.OVAL; setColor(color("ring")) }
                line.addView(dot, LinearLayout.LayoutParams(app.dp(8), app.dp(8)).apply { marginStart = app.dp(6) })
            }
            list.addView(line, margins(app))
        }
        val more = scene.getInt("more")
        if (more > 0) {
            val line = line(app, color("back"), 12)
            line.addView(words(app, "+$more", color("text")))
            list.addView(line, margins(app))
        }
    }

    private fun margins(app: Context) =
        LinearLayout.LayoutParams(WRAP_CONTENT, app.dp(36)).apply { bottomMargin = app.dp(4) }

    private fun line(app: Context, back: Int, start: Int) = LinearLayout(app).apply {
        gravity = Gravity.CENTER_VERTICAL
        background = GradientDrawable().apply { cornerRadius = app.dp(18).toFloat(); setColor(back) }
        setPaddingRelative(app.dp(start), 0, app.dp(12), 0)
    }

    private fun words(app: Context, text: String, color: Int) = TextView(app).apply {
        this.text = text
        setTextColor(color)
        textSize = 13f
        typeface = Typeface.DEFAULT_BOLD
        maxLines = 1
        ellipsize = TextUtils.TruncateAt.END
        maxWidth = app.dp(150)
    }

    private fun Context.dp(size: Int) = (size * resources.displayMetrics.density).toInt()

    /** Кружок с аватаркой или буквой; вокруг говорящего — ободок. */
    private class Face(
        context: Context, private val picture: Bitmap?, private val letter: String, private val tint: Int,
        private val ink: Int, private val ring: Int,
    ) : View(context) {
        private val pen = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG)

        override fun onDraw(canvas: Canvas) {
            val half = width / 2f
            val edge = width / 15f
            val radius = half - edge * 1.5f
            if (ring != Color.TRANSPARENT) {
                pen.style = Paint.Style.STROKE
                pen.strokeWidth = edge
                pen.color = ring
                canvas.drawCircle(half, half, half - edge / 2, pen)
                pen.style = Paint.Style.FILL
            }
            pen.color = tint
            if (picture != null) {
                val scale = radius * 2 / minOf(picture.width, picture.height)
                pen.shader = BitmapShader(picture, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP).apply {
                    setLocalMatrix(Matrix().apply { setScale(scale, scale); postTranslate(half - radius, half - radius) })
                }
            }
            canvas.drawCircle(half, half, radius, pen)
            pen.shader = null
            if (picture != null) return
            pen.color = ink
            pen.textAlign = Paint.Align.CENTER
            pen.textSize = radius
            pen.typeface = Typeface.DEFAULT_BOLD
            canvas.drawText(letter, half, half - (pen.ascent() + pen.descent()) / 2, pen)
        }
    }
}
