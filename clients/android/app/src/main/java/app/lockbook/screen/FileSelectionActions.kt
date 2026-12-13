package app.lockbook.screen

import android.annotation.SuppressLint
import android.content.res.ColorStateList
import android.view.LayoutInflater
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewGroup
import androidx.annotation.DrawableRes
import androidx.annotation.StringRes
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.accessibility.AccessibilityNodeInfoCompat.AccessibilityActionCompat
import androidx.core.view.doOnLayout
import androidx.core.view.isVisible
import androidx.core.view.updatePadding
import androidx.dynamicanimation.animation.FloatPropertyCompat
import androidx.dynamicanimation.animation.SpringAnimation
import androidx.fragment.app.Fragment
import androidx.fragment.app.activityViewModels
import androidx.interpolator.view.animation.FastOutSlowInInterpolator
import androidx.lifecycle.lifecycleScope
import app.lockbook.R
import app.lockbook.databinding.FileSelectionActionButtonBinding
import app.lockbook.model.AlertModel
import app.lockbook.model.FileOperationsViewModel
import app.lockbook.model.FileTreeViewModel
import app.lockbook.model.MainNavigationAction
import app.lockbook.model.MainScreenViewModel
import app.lockbook.model.TransientScreen
import com.google.android.material.color.MaterialColors
import com.google.android.material.motion.MotionUtils
import com.google.android.material.snackbar.Snackbar
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import net.lockbook.File
import net.lockbook.Lb
import net.lockbook.LbError
import java.lang.ref.WeakReference
import kotlin.math.abs
import kotlin.math.roundToInt
import com.google.android.material.R as MaterialR

internal enum class FileSelectionAction(
    @param:StringRes val titleRes: Int,
    @param:DrawableRes val iconRes: Int,
    val singleSelectionOnly: Boolean = false,
    val documentOnly: Boolean = false,
    val destructive: Boolean = false,
) {
    Rename(R.string.menu_list_files_rename, R.drawable.ic_baseline_text_format_24, singleSelectionOnly = true),
    OpenInNewTab(
        R.string.menu_list_files_open_in_new_tab,
        R.drawable.ic_outline_tab_24,
        documentOnly = true,
    ),
    Duplicate(
        R.string.duplicate,
        R.drawable.baseline_content_copy_24,
        singleSelectionOnly = true,
        documentOnly = true,
    ),
    Move(R.string.menu_list_files_move, R.drawable.ic_baseline_content_cut_24),
    Pin(R.string.pin, R.drawable.ic_outline_push_pin_24),
    Share(R.string.menu_list_files_share, R.drawable.ic_baseline_group_24, singleSelectionOnly = true),
    Export(R.string.export, R.drawable.ic_baseline_share_24),
    Info(R.string.menu_list_files_info, R.drawable.ic_baseline_info_24, singleSelectionOnly = true),
    Delete(R.string.menu_list_files_delete, R.drawable.ic_outline_delete_24, destructive = true),
    ;

    fun isAvailableFor(files: List<File>): Boolean =
        files.isNotEmpty() &&
            (!singleSelectionOnly || files.size == 1) &&
            (!documentOnly || files.any { it.type == File.FileType.Document })
}

// Keep list padding fixed while the selection bar animates.
internal fun View.expandedSelectionBarHeight(): Int {
    val navigationInset = ViewCompat.getRootWindowInsets(this)?.getInsets(WindowInsetsCompat.Type.navigationBars())?.bottom ?: 0
    return navigationInset +
        resources.getDimensionPixelSize(R.dimen.file_selection_handle_height) +
        resources.getDimensionPixelSize(R.dimen.file_selection_handle_spacing) +
        resources.getDimensionPixelSize(R.dimen.file_selection_action_height) +
        resources.getDimensionPixelSize(R.dimen.file_selection_padding_expanded)
}

internal class FileSelectionBottomBarController(
    private val root: View,
    private val onAction: (FileSelectionAction, List<File>) -> Unit,
    private val onClearSelection: () -> Unit,
    private val onVisibilityChanged: (Boolean) -> Unit = {},
) {
    private val handle = root.findViewById<View>(R.id.file_selection_handle)
    private val content = root.findViewById<View>(R.id.file_selection_content)
    private val actions = root.findViewById<ViewGroup>(R.id.file_selection_actions)
    private val expandedPadding = root.resources.getDimensionPixelSize(R.dimen.file_selection_padding_expanded)
    private val collapsedPadding = root.resources.getDimensionPixelSize(R.dimen.file_selection_padding_collapsed)
    private var targetPadding = expandedPadding
    private val paddingSpring =
        SpringAnimation(
            content,
            object : FloatPropertyCompat<View>("bottomPadding") {
                override fun getValue(view: View): Float = view.paddingBottom.toFloat()

                override fun setValue(
                    view: View,
                    value: Float,
                ) {
                    val padding = value.roundToInt()
                    if (padding != view.paddingBottom) view.updatePadding(bottom = padding)
                }
            },
        ).apply {
            spring =
                MotionUtils.resolveThemeSpringForce(
                    root.context,
                    MaterialR.attr.motionSpringFastSpatial,
                    MaterialR.style.Motion_Material3_Spring_Standard_Fast_Spatial,
                )
            setMinValue(collapsedPadding.toFloat())
            setMaxValue(expandedPadding.toFloat())
        }
    private val actionButtons = FileSelectionAction.entries.associateWith(::addAction)
    private var renderedState = FileSelectionUiState()

    init {
        root.isVisible = false
        enableDragToDismiss()
        ViewCompat.replaceAccessibilityAction(handle, AccessibilityActionCompat.ACTION_DISMISS, null) { _, _ ->
            onClearSelection()
            true
        }
    }

    // The handle’s dismiss action provides the accessible equivalent of the drag gesture.
    @SuppressLint("ClickableViewAccessibility")
    private fun enableDragToDismiss() {
        val slop = ViewConfiguration.get(root.context).scaledTouchSlop
        var startX = 0f
        var startY: Float? = null
        var dragging = false
        // Buttons and the horizontal action list handle their own touches first.
        root.setOnTouchListener { _, event ->
            if (!renderedState.isActive) return@setOnTouchListener false
            when (event.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    startX = event.rawX
                    startY = event.rawY
                    dragging = false
                }

                MotionEvent.ACTION_MOVE -> {
                    val distance = event.rawY - (startY ?: return@setOnTouchListener true)
                    if (!dragging && distance > slop && distance > abs(event.rawX - startX)) {
                        root.animate().cancel()
                        root.alpha = 1f
                        paddingSpring.cancel()
                        targetPadding = content.paddingBottom
                        dragging = true
                    }
                    if (dragging) root.translationY = (distance - slop).coerceAtLeast(0f)
                }

                MotionEvent.ACTION_CANCEL, MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_DOWN -> {
                    startY = null
                    if (dragging) {
                        dragging = false
                        if (event.actionMasked == MotionEvent.ACTION_UP && root.translationY >= root.height / 4f) {
                            onClearSelection()
                        } else {
                            root
                                .animate()
                                .translationY(0f)
                                .setDuration(SHEET_ENTER_DURATION_MS)
                                .start()
                        }
                    }
                }
            }
            true
        }
    }

    fun render(
        state: FileSelectionUiState,
        title: String? = null,
    ) {
        if (state.isActive) {
            handle.contentDescription = title ?: root.context.getString(R.string.files_list_items_selected, state.selectedCount)
            actionButtons.forEach { (action, button) ->
                button.isVisible = action in state.visibleActions
            }
        }

        val visibilityChanged = state.isActive != renderedState.isActive
        renderedState = state
        if (visibilityChanged) setSheetVisible(state.isActive)
    }

    fun onListScrolled(dy: Int) {
        if (!renderedState.isActive || dy == 0) return

        val padding = (targetPadding - dy).coerceIn(collapsedPadding, expandedPadding)
        if (padding == targetPadding) return

        targetPadding = padding
        paddingSpring.animateToFinalPosition(padding.toFloat())
    }

    private fun setSheetVisible(isVisible: Boolean) {
        root.animate().cancel()
        if (isVisible) showSheet() else hideSheet()
        onVisibilityChanged(isVisible)
    }

    private fun showSheet() {
        val startOffscreen = !root.isVisible
        targetPadding = expandedPadding
        content.updatePadding(bottom = expandedPadding)
        root.isVisible = true
        root.doOnLayout {
            if (!renderedState.isActive) return@doOnLayout
            if (startOffscreen) root.translationY = root.height.toFloat()
            root
                .animate()
                .translationY(0f)
                .alpha(1f)
                .setDuration(SHEET_ENTER_DURATION_MS)
                .setInterpolator(FastOutSlowInInterpolator())
                .start()
        }
    }

    private fun hideSheet() {
        paddingSpring.cancel()
        root
            .animate()
            .translationY(root.height.toFloat())
            .alpha(0f)
            .setDuration(SHEET_EXIT_DURATION_MS)
            .setInterpolator(FastOutSlowInInterpolator())
            .withEndAction {
                if (!renderedState.isActive) {
                    root.isVisible = false
                    root.alpha = 1f
                    root.translationY = 0f
                }
            }.start()
    }

    private fun addAction(action: FileSelectionAction): View {
        val binding =
            FileSelectionActionButtonBinding.inflate(
                LayoutInflater.from(root.context),
                actions,
                false,
            )
        binding.root.apply {
            setText(action.titleRes)
            setIconResource(action.iconRes)
            if (action.destructive) {
                val error = MaterialColors.getColor(this, androidx.appcompat.R.attr.colorError)
                setTextColor(error)
                iconTint = ColorStateList.valueOf(error)
            }
            setOnClickListener { onAction(action, renderedState.selectedFiles) }
        }
        actions.addView(binding.root)
        return binding.root
    }
}

private const val SHEET_ENTER_DURATION_MS = 220L
private const val SHEET_EXIT_DURATION_MS = 240L

internal class FileSelectionActionDispatcher(
    private val fragment: Fragment,
    private val mainScreenModel: MainScreenViewModel,
    private val fileTreeModel: FileTreeViewModel,
    private val snackbarAnchor: View,
    private val onClearSelection: () -> Unit,
    private val onAddPinnedEmoji: ((File) -> Unit)? = null,
) {
    private val alertModel = AlertModel(WeakReference(fragment.requireActivity()), snackbarAnchor)
    private val fileOperations: FileOperationsViewModel by fragment.activityViewModels()

    fun dispatch(
        action: FileSelectionAction,
        files: List<File>,
    ) {
        if (files.isEmpty()) return
        when (action) {
            FileSelectionAction.Pin -> {
                pin(files)
            }

            FileSelectionAction.Info -> {
                files.singleOrNull()?.let { mainScreenModel.launchTransientScreen(TransientScreen.Info(it)) }
            }

            FileSelectionAction.Rename -> {
                files.singleOrNull()?.let { mainScreenModel.launchTransientScreen(TransientScreen.Rename(it)) }
            }

            FileSelectionAction.OpenInNewTab -> {
                files
                    .filter { it.type == File.FileType.Document }
                    .forEach { file ->
                        mainScreenModel.navigate(MainNavigationAction.OpenDocument(file.id, newFile = true))
                    }
                onClearSelection()
            }

            FileSelectionAction.Duplicate -> {
                files.singleOrNull()?.let(::duplicate)
            }

            FileSelectionAction.Move -> {
                mainScreenModel.launchTransientScreen(TransientScreen.Move(files))
            }

            FileSelectionAction.Delete -> {
                mainScreenModel.launchTransientScreen(TransientScreen.Delete(files))
            }

            FileSelectionAction.Share -> {
                files.singleOrNull()?.let { mainScreenModel.launchTransientScreen(TransientScreen.Share(it)) }
            }

            FileSelectionAction.Export -> {
                fileOperations.requestExport(files)
                onClearSelection()
            }
        }
    }

    private fun pin(files: List<File>) {
        val newlyPinned = fileTreeModel.pinFiles(files)
        val message = if (newlyPinned.isEmpty()) R.string.already_pinned else R.string.pinned
        val snackbar = makeSnackbar(message)
        if (newlyPinned.size == 1 && onAddPinnedEmoji != null) {
            files.firstOrNull { it.id == newlyPinned.single().id }?.let { file ->
                snackbar.setAction(R.string.add_emoji) { onAddPinnedEmoji.invoke(file) }
            }
        }
        snackbar.show()
        onClearSelection()
    }

    private fun duplicate(file: File) {
        fragment.viewLifecycleOwner.lifecycleScope.launch(Dispatchers.IO) {
            try {
                Lb.duplicateFile(file.id)
                withContext(Dispatchers.Main) {
                    fileTreeModel.reloadFiles()
                    makeSnackbar(R.string.duplicated).show()
                    onClearSelection()
                }
            } catch (error: LbError) {
                alertModel.notifyError(error)
            }
        }
    }

    private fun makeSnackbar(
        @StringRes messageRes: Int,
    ): Snackbar =
        Snackbar
            .make(snackbarAnchor, messageRes, Snackbar.LENGTH_SHORT)
            .setAnchorView(snackbarAnchor)
}
