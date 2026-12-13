package android.view

import android.content.Context

// android.view.SurfaceView 桩：FrameView 继承它，用到 width / height 与 holder。
// 真机上这两个尺寸来自窗口布局；桩里由测试直接赋值。
// 必须是 open/abstract：被测代码 `class FrameView(...) : SurfaceView(...)` 要继承它。
abstract class SurfaceView(@Suppress("UNUSED_PARAMETER") context: Context = Context()) : View() {
    // FrameView.init 里 holder.addCallback(this)，所以 holder 必须是个真的可注册实现。
    open val holder: FakeSurfaceHolder = FakeSurfaceHolder(1, 1)
}
