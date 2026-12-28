package hk.v8.v9

import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.*
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Bundle
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import android.widget.*
import com.google.zxing.*
import com.google.zxing.common.HybridBinarizer
import com.journeyapps.barcodescanner.BarcodeCallback
import com.journeyapps.barcodescanner.BarcodeResult
import com.journeyapps.barcodescanner.BarcodeView
import com.journeyapps.barcodescanner.DefaultDecoderFactory
import com.journeyapps.barcodescanner.Size

/**
 * The QR scan page: portrait only, the camera full screen, a square frame with four corner brackets, a hint under it,
 * a back arrow and title on top and "相册" (a picture from the album) at the bottom. Returns the code as [RESULT_TEXT].
 */
class ScanActivity : Activity() {
    companion object { const val RESULT_TEXT = "text" }
    private lateinit var camera: BarcodeView
    private var allowed = false
    private val frameSide get() = minOf(resources.displayMetrics.widthPixels * 68 / 100, dp(300))
    private fun dp(n: Int) = (resources.displayMetrics.density * n).toInt()

    /** The dimmed surround, the corner brackets, the hint, and the scan: a line with a trail of grid, top to bottom. */
    private inner class Overlay : View(this) {
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        private val started = System.currentTimeMillis()
        override fun onDraw(canvas: Canvas) {
            val w = width.toFloat(); val h = height.toFloat()
            val side = frameSide.toFloat()
            val box = RectF((w - side) / 2, (h - side) / 2, (w + side) / 2, (h + side) / 2)
            // everything but the frame is dimmed
            paint.style = Paint.Style.FILL
            paint.color = Color.argb(105, 0, 0, 0)
            canvas.save()
            canvas.clipOutRect(box)
            canvas.drawRect(0f, 0f, w, h, paint)
            canvas.restore()
            // the scan runs the whole width, from the top of the frame down to above the buttons, and starts again
            val from = box.top
            val to = h * 0.756f
            val t = (System.currentTimeMillis() - started) % 2600 / 2600f
            val y = from + (to - from) * t
            val fade = minOf(1f, t * 12, (1 - t) * 12)
            val band = dp(46).toFloat()
            val cell = dp(9).toFloat()
            canvas.save()
            canvas.clipRect(0f, maxOf(from, y - band), w, y)
            paint.shader = LinearGradient(0f, y - band, 0f, y, Color.argb(0, 255, 255, 255), Color.argb((70 * fade).toInt(), 255, 255, 255), Shader.TileMode.CLAMP)
            canvas.drawRect(0f, y - band, w, y, paint)
            paint.shader = LinearGradient(0f, y - band, 0f, y, Color.argb(0, 255, 255, 255), Color.argb((200 * fade).toInt(), 255, 255, 255), Shader.TileMode.CLAMP)
            paint.style = Paint.Style.STROKE
            paint.strokeWidth = maxOf(1f, dp(1) / 2f)
            var x = cell / 2
            while (x < w) { canvas.drawLine(x, y - band, x, y, paint); x += cell }
            var gy = y
            while (gy > y - band) { canvas.drawLine(0f, gy, w, gy, paint); gy -= cell }
            paint.shader = null
            canvas.restore()
            paint.style = Paint.Style.STROKE
            paint.strokeWidth = dp(1).toFloat()
            paint.color = Color.argb((255 * fade).toInt(), 255, 255, 255)
            canvas.drawLine(0f, y, w, y, paint)
            // the corners
            paint.color = Color.WHITE
            paint.strokeWidth = dp(2).toFloat() + dp(1) / 2f
            paint.strokeCap = Paint.Cap.ROUND
            val arm = dp(17).toFloat()
            val r = dp(8).toFloat()
            fun corner(cx: Float, cy: Float, sx: Float, sy: Float) {
                val path = Path()
                path.moveTo(cx, cy + sy * arm)
                path.lineTo(cx, cy + sy * r)
                path.quadTo(cx, cy, cx + sx * r, cy)
                path.lineTo(cx + sx * arm, cy)
                canvas.drawPath(path, paint)
            }
            corner(box.left, box.top, 1f, 1f); corner(box.right, box.top, -1f, 1f)
            corner(box.left, box.bottom, 1f, -1f); corner(box.right, box.bottom, -1f, -1f)
            // the hint, under the frame
            paint.style = Paint.Style.FILL
            paint.textAlign = Paint.Align.CENTER
            paint.textSize = 14f * resources.displayMetrics.scaledDensity
            canvas.drawText("请将二维码对准扫码框中心", w / 2, box.bottom + dp(34), paint)
            if (isShown) postInvalidateOnAnimation()
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        requestedOrientation = android.content.pm.ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
        window.statusBarColor = Color.TRANSPARENT
        window.navigationBarColor = Color.TRANSPARENT
        window.decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_LAYOUT_STABLE or View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
        val frame = FrameLayout(this).apply { setBackgroundColor(Color.BLACK) }
        camera = BarcodeView(this).apply {
            decoderFactory = DefaultDecoderFactory(listOf(BarcodeFormat.QR_CODE))
            framingRectSize = Size(frameSide, frameSide)
        }
        frame.addView(camera, FrameLayout.LayoutParams(-1, -1))
        frame.addView(Overlay(), FrameLayout.LayoutParams(-1, -1))

        fun text(t: String, size: Float, bold: Boolean = false) = TextView(this).apply {
            text = t; textSize = size; setTextColor(Color.WHITE); gravity = Gravity.CENTER
            if (bold) setTypeface(null, 1)
            setShadowLayer(dp(3).toFloat(), 0f, dp(1).toFloat(), Color.argb(120, 0, 0, 0))
        }
        // the top bar: back arrow and the title
        val top = FrameLayout(this)
        top.addView(text("扫描二维码", 18f), FrameLayout.LayoutParams(-1, dp(48)))
        top.addView(ImageButton(this).apply {
            setImageResource(R.drawable.ic_chevron_left); setColorFilter(Color.WHITE); background = null
            scaleType = ImageView.ScaleType.CENTER_INSIDE; setPadding(dp(14), dp(14), dp(14), dp(14))
            contentDescription = "返回"; setOnClickListener { finish() }
        }, FrameLayout.LayoutParams(dp(48), dp(48), Gravity.START))
        frame.addView(top, FrameLayout.LayoutParams(-1, -2, Gravity.TOP))

        // the bottom: two round buttons, the torch on the left and the album on the right
        fun round(icon: Int, label: String, click: () -> Unit) = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL; gravity = Gravity.CENTER_HORIZONTAL
            addView(ImageView(this@ScanActivity).apply {
                setImageResource(icon); setColorFilter(Color.WHITE); setPadding(dp(10), dp(10), dp(10), dp(10))
                background = GradientDrawable().apply { shape = GradientDrawable.OVAL; setColor(Color.argb(95, 255, 255, 255)) }
            }, LinearLayout.LayoutParams(dp(46), dp(46)))
            addView(text(label, 12f).apply { setPadding(0, dp(8), 0, 0); setShadowLayer(0f, 0f, 0f, 0) })
            setOnClickListener { click() }
        }
        var lit = false
        val torch = round(R.drawable.ic_torch, "手电筒") {
            lit = !lit
            runCatching { camera.setTorch(lit) }
        }
        val album = round(R.drawable.composer_album, "相册") { pickPicture() }
        val buttons = LinearLayout(this).apply {
            addView(torch, LinearLayout.LayoutParams(0, -2, 1f))
            addView(album, LinearLayout.LayoutParams(0, -2, 1f))
        }
        frame.addView(buttons, FrameLayout.LayoutParams(-1, -2, Gravity.BOTTOM))

        frame.setOnApplyWindowInsetsListener { _, insets ->
            top.setPadding(0, insets.systemWindowInsetTop, 0, 0)
            // the buttons sit about 85 % of the way down
            (buttons.layoutParams as FrameLayout.LayoutParams).bottomMargin = maxOf(insets.systemWindowInsetBottom + dp(16), resources.displayMetrics.heightPixels * 15 / 100 - dp(52))
            buttons.requestLayout()
            insets
        }
        setContentView(frame)
        if (checkSelfPermission(android.Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) allowed = true
        else requestPermissions(arrayOf(android.Manifest.permission.CAMERA), 94)
    }

    override fun onRequestPermissionsResult(code: Int, permissions: Array<out String>, results: IntArray) {
        if (code != 94) return
        allowed = results.firstOrNull() == PackageManager.PERMISSION_GRANTED
        if (allowed) listen() else Toast.makeText(this, "相机不可用，请检查权限或从相册选择", Toast.LENGTH_LONG).show()
    }

    private fun listen() {
        camera.resume()
        camera.decodeSingle(object : BarcodeCallback {
            override fun barcodeResult(result: BarcodeResult) { finish(result.text) }
            override fun possibleResultPoints(points: MutableList<ResultPoint>) {}
        })
    }
    private fun finish(text: String) {
        camera.pause()
        setResult(RESULT_OK, Intent().putExtra(RESULT_TEXT, text))
        finish()
    }
    override fun onResume() { super.onResume(); if (allowed) listen() }
    override fun onPause() { camera.pause(); super.onPause() }

    private fun pickPicture() {
        runCatching { startActivityForResult(Intent(Intent.ACTION_GET_CONTENT).setType("image/*"), 95) }
            .onFailure { Toast.makeText(this, "无法打开相册", Toast.LENGTH_SHORT).show() }
    }
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode != 95) { super.onActivityResult(requestCode, resultCode, data); return }
        val uri: Uri = data?.data?.takeIf { resultCode == RESULT_OK } ?: return
        val text = runCatching { readCode(uri) }.getOrNull()
        if (text.isNullOrEmpty()) Toast.makeText(this, "图片中没有找到二维码", Toast.LENGTH_SHORT).show() else finish(text)
    }
    /** The QR code in a picture, which is read at most 2048 px on its long side. */
    private fun readCode(uri: Uri): String? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        contentResolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, bounds) }
        var sample = 1
        while (maxOf(bounds.outWidth, bounds.outHeight) / sample > 2048) sample *= 2
        val bitmap = contentResolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, BitmapFactory.Options().apply { inSampleSize = sample }) } ?: return null
        val pixels = IntArray(bitmap.width * bitmap.height)
        bitmap.getPixels(pixels, 0, bitmap.width, 0, 0, bitmap.width, bitmap.height)
        val source = RGBLuminanceSource(bitmap.width, bitmap.height, pixels)
        val reader = MultiFormatReader().apply {
            setHints(mapOf(DecodeHintType.POSSIBLE_FORMATS to listOf(BarcodeFormat.QR_CODE), DecodeHintType.TRY_HARDER to true))
        }
        return runCatching { reader.decodeWithState(BinaryBitmap(HybridBinarizer(source))).text }.getOrNull()
            ?: runCatching { reader.decodeWithState(BinaryBitmap(HybridBinarizer(source.invert()))).text }.getOrNull()
    }
}
