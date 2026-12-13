package android.view

// android.view.MotionEvent 桩：FrameView 不用它，但 Native 的指针掩码按这些值定义，留常量对齐。
object MotionEvent {
    const val ACTION_MOVE = 0
    const val ACTION_DOWN = 1
    const val ACTION_UP = 2
    const val ACTION_CANCEL = 3
    const val BUTTON_PRIMARY = 1
    const val BUTTON_SECONDARY = 2
    const val BUTTON_TERTIARY = 4
}
