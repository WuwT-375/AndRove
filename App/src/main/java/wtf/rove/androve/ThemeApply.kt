package wtf.rove.androve

import android.app.Activity
import android.graphics.drawable.GradientDrawable
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.EditText
import android.widget.TextView
import com.google.android.material.button.MaterialButton

object ThemeApply {
    fun PaintActivity(Host: Activity) {
        val Theme = ThemeStore.Active(Host)
        Host.window.statusBarColor = Theme.Background
        Host.window.navigationBarColor = Theme.Background
        val Root = Host.findViewById<View>(android.R.id.content)
        PaintTree(Root, Theme)
    }

    fun PaintTree(Node: View?, Theme: AppTheme) {
        if (Node == null) {
            return
        }
        when (Node) {
            is EditText -> {
                Node.setTextColor(Theme.Text)
                Node.setHintTextColor(Theme.Muted)
                Node.setBackgroundColor(Theme.Card)
            }
            is Button -> {
                Node.setTextColor(Theme.Text)
                if (Node.background == null || Node is MaterialButton) {
                    Node.setBackgroundColor(Theme.Primary)
                }
            }
            is TextView -> {
                if (Node.currentTextColor == 0 || (Node.currentTextColor and 0x00FFFFFF) > 0x808080) {
                    // leave explicit light labels; still tint generic ones
                }
            }
        }
        if (Node is ViewGroup) {
            for (Index in 0 until Node.childCount) {
                PaintTree(Node.getChildAt(Index), Theme)
            }
        }
    }

    fun CardBackground(Theme: AppTheme, RadiusDp: Float, Density: Float): GradientDrawable {
        val Shape = GradientDrawable()
        Shape.cornerRadius = RadiusDp * Density
        Shape.setColor(Theme.Card)
        return Shape
    }

    fun Round(Theme: AppTheme, ColorValue: Int, RadiusDp: Float, Density: Float): GradientDrawable {
        val Shape = GradientDrawable()
        Shape.cornerRadius = RadiusDp * Density
        Shape.setColor(ColorValue)
        return Shape
    }
}
