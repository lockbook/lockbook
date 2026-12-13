@file:Suppress(
    "ktlint:standard:backing-property-naming",
    "ktlint:standard:no-wildcard-imports",
)

package app.lockbook.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.os.Bundle
import android.text.TextUtils
import android.view.Gravity
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.LinearLayout
import android.widget.TextView
import androidx.activity.OnBackPressedCallback
import androidx.appcompat.app.AlertDialog
import androidx.core.graphics.ColorUtils
import androidx.core.view.doOnLayout
import androidx.core.view.isVisible
import androidx.core.widget.doAfterTextChanged
import androidx.fragment.app.activityViewModels
import androidx.lifecycle.asLiveData
import androidx.lifecycle.lifecycleScope
import app.lockbook.R
import app.lockbook.databinding.ShareRecipientChipBinding
import app.lockbook.databinding.SheetShareFileBinding
import app.lockbook.model.AccountStore
import app.lockbook.model.FileMetadataStore
import app.lockbook.model.FileShareRecipient
import app.lockbook.model.FileTreeViewModel
import app.lockbook.model.MetadataLoadState
import app.lockbook.model.fileShareAccess
import app.lockbook.model.isOtherKnownUsername
import app.lockbook.screen.UpdateFilesUI
import app.lockbook.util.harmonizedIdentityColors
import com.google.android.material.bottomsheet.BottomSheetBehavior
import com.google.android.material.bottomsheet.BottomSheetDialog
import com.google.android.material.bottomsheet.BottomSheetDialogFragment
import com.google.android.material.color.MaterialColors
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.google.android.material.snackbar.Snackbar
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import net.lockbook.File
import net.lockbook.File.ShareMode
import net.lockbook.Lb
import net.lockbook.LbError
import net.lockbook.LbError.LbEC
import timber.log.Timber

class ShareFileBottomSheetFragment : BottomSheetDialogFragment() {
    private var _binding: SheetShareFileBinding? = null
    private val binding get() = _binding!!
    private val fileTreeViewModel: FileTreeViewModel by activityViewModels()
    private val fileId by lazy { requireArguments().getString(FILE_ID_KEY)!! }
    private var contactUsernames: List<String> = emptyList()
    private var recipients: List<FileShareRecipient> = emptyList()
    private var removingUsername: String? = null
    private var unshareConfirmation: AlertDialog? = null

    companion object {
        const val TAG = "ShareFileBottomSheetFragment"
        private const val FILE_ID_KEY = "file_id"
        private const val FILE_NAME_KEY = "file_name"
        private const val INVITE_FORM_VISIBLE_KEY = "invite_form_visible"
        private const val REMOVING_USERNAME_KEY = "removing_username"

        fun newInstance(file: File): ShareFileBottomSheetFragment =
            ShareFileBottomSheetFragment().apply {
                arguments =
                    Bundle().apply {
                        putString(FILE_ID_KEY, file.id)
                        putString(FILE_NAME_KEY, file.name)
                    }
            }
    }

    override fun onCreateView(
        inflater: LayoutInflater,
        container: ViewGroup?,
        savedInstanceState: Bundle?,
    ): View {
        _binding = SheetShareFileBinding.inflate(inflater, container, false)
        return binding.root
    }

    override fun onViewCreated(
        view: View,
        savedInstanceState: Bundle?,
    ) {
        super.onViewCreated(view, savedInstanceState)
        configureShareView(savedInstanceState)
    }

    private fun configureShareView(savedInstanceState: Bundle?) {
        binding.shareFileName.text = requireArguments().getString(FILE_NAME_KEY)
        binding.shareFileInviteName.text = binding.shareFileName.text
        FileMetadataStore.snapshots
            .combine(FileMetadataStore.loadState, ::Pair)
            .asLiveData()
            .observe(viewLifecycleOwner) { (snapshot, loadState) ->
                val failed = loadState is MetadataLoadState.Failed
                binding.shareFileAccessStatus.isVisible = failed
                when {
                    failed -> {
                        binding.shareFileSharedSection.isVisible = false
                        binding.shareFileLinkActions.isVisible = false
                    }

                    snapshot != null -> {
                        val current = snapshot.idsAndFiles[fileId]
                        if (current == null) {
                            dismissAllowingStateLoss()
                        } else {
                            binding.shareFileName.text = current.name
                            binding.shareFileInviteName.text = current.name
                            renderFileAccess(current, snapshot.idsAndFiles)
                        }
                    }
                }
            }
        fileTreeViewModel.sharingContacts.observe(viewLifecycleOwner) { contacts ->
            contactUsernames = contacts.map { it.username }.filter { isOtherKnownUsername(it, AccountStore.username) }
            updateAccessRow()
        }
        binding.shareFileAccessPeople.doOnLayout { updateAccessRow() }
        binding.shareFileAddPerson.setOnClickListener { showInviteForm() }
        binding.shareFileAddFirstPerson.setOnClickListener { showInviteForm() }
        binding.shareFileBack.setOnClickListener { showMainSheet() }
        (requireDialog() as BottomSheetDialog).onBackPressedDispatcher.addCallback(
            viewLifecycleOwner,
            object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() {
                    if (!binding.shareFileBack.isEnabled) return
                    if (binding.shareFileInviteForm.isVisible) {
                        showMainSheet()
                    } else {
                        dismiss()
                    }
                }
            },
        )
        binding.shareFileAccessMode.setText(getString(R.string.share_mode_read), false)
        binding.shareFileAccessMode.setOnItemClickListener { _, _, _, _ ->
            binding.shareFileErrorContainer.isVisible = false
        }
        binding.shareFileAddUser.setOnClickListener { submitAccessChange() }
        binding.shareFileUsername.doAfterTextChanged {
            binding.shareFileUsernameLayout.error = null
            binding.shareFileErrorContainer.isVisible = false
        }
        binding.shareFileUsername.setOnEditorActionListener { _, actionId, _ ->
            if (actionId == EditorInfo.IME_ACTION_DONE) {
                submitAccessChange()
                true
            } else {
                false
            }
        }
        binding.shareFileCopyLink.setOnClickListener { copyLockbookLink() }
        val restoredUsername = savedInstanceState?.getString(REMOVING_USERNAME_KEY)
        if (restoredUsername != null) {
            if (isOtherKnownUsername(restoredUsername, AccountStore.username)) showRemoveForm(restoredUsername)
        } else if (savedInstanceState?.getBoolean(INVITE_FORM_VISIBLE_KEY) == true) {
            showInviteForm(clearUsername = false)
        }
    }

    override fun onStart() {
        super.onStart()
        (dialog as? BottomSheetDialog)?.behavior?.apply {
            state = BottomSheetBehavior.STATE_EXPANDED
            skipCollapsed = true
        }
    }

    override fun onDestroyView() {
        unshareConfirmation?.dismiss()
        unshareConfirmation = null
        _binding = null
        super.onDestroyView()
    }

    override fun onSaveInstanceState(outState: Bundle) {
        outState.putString(REMOVING_USERNAME_KEY, removingUsername)
        outState.putBoolean(INVITE_FORM_VISIBLE_KEY, _binding?.shareFileInviteForm?.isVisible == true)
        super.onSaveInstanceState(outState)
    }

    private fun showInviteForm(
        username: String = "",
        clearUsername: Boolean = true,
    ) {
        if (!binding.shareFileAddUser.isEnabled) return
        removingUsername = null
        binding.shareFileInviteTitle.setText(R.string.add_user)
        binding.shareFileAddUser.setText(R.string.grant_access)
        binding.shareFileUsername.isEnabled = true
        binding.shareFileAccessModeLayout.isVisible = true
        binding.shareFileErrorContainer.isVisible = false
        if (clearUsername) {
            binding.shareFileUsername.setText(username)
            binding.shareFileUsername.setSelection(binding.shareFileUsername.length())
        }
        binding.shareFileMainContent.visibility = View.INVISIBLE
        binding.shareFileInviteForm.isVisible = true
        binding.shareFileUsername.requestFocus()
    }

    private fun showRemoveForm(username: String) {
        if (!binding.shareFileAddUser.isEnabled) return
        removingUsername = username
        binding.shareFileInviteTitle.setText(R.string.remove_access)
        binding.shareFileAddUser.setText(R.string.remove_access)
        binding.shareFileUsername.setText(username)
        binding.shareFileUsername.isEnabled = false
        binding.shareFileUsernameLayout.error = null
        binding.shareFileAccessModeLayout.isVisible = false
        binding.shareFileErrorContainer.isVisible = false
        binding.shareFileMainContent.visibility = View.INVISIBLE
        binding.shareFileInviteForm.isVisible = true
        hideKeyboard()
        binding.shareFileAddUser.requestFocus()
    }

    private fun hideKeyboard() {
        (requireContext().getSystemService(Context.INPUT_METHOD_SERVICE) as InputMethodManager)
            .hideSoftInputFromWindow(binding.shareFileUsername.windowToken, 0)
    }

    private fun showMainSheet() {
        removingUsername = null
        binding.shareFileInviteForm.visibility = View.INVISIBLE
        binding.shareFileMainContent.isVisible = true
        binding.shareFileErrorContainer.isVisible = false
        binding.shareFileUsernameLayout.error = null
        hideKeyboard()
        binding.shareFileName.requestFocus()
    }

    private fun renderFileAccess(
        file: File,
        files: Map<String, File>,
    ) {
        val access = fileShareAccess(file, files, AccountStore.username)
        recipients = access.recipients
        binding.shareFileLinkActions.isVisible = recipients.isNotEmpty() || access.sharedWithMe
        updateSharedChips()
        updateAccessRow()
        val selected = removingUsername
        if (selected != null && binding.shareFileBack.isEnabled &&
            recipients.none { it.username == selected && it.removable }
        ) {
            showMainSheet()
        }
    }

    private fun updateAccessRow() {
        val contacts = contactUsernames.filter { contact -> recipients.none { it.username.equals(contact, ignoreCase = true) } }
        val hasContacts = contacts.isNotEmpty()
        binding.shareFileAccessEmpty.isVisible = !hasContacts
        binding.shareFileAccessPeople.isVisible = hasContacts
        binding.shareFileAvatarList.removeAllViews()
        if (!hasContacts) return

        val avatarSize = (56 * resources.displayMetrics.density).toInt()
        val avatarSpacing = (4 * resources.displayMetrics.density).toInt()
        val labelSpacing = (4 * resources.displayMetrics.density).toInt()
        val minLabelWidth = (64 * resources.displayMetrics.density).toInt()
        val maxLabelWidth = (72 * resources.displayMetrics.density).toInt()
        val addButtonWidth =
            binding.shareFileAddPerson.width.takeIf { it > 0 } ?: avatarSize
        val availableWidth =
            (binding.shareFileAccessPeople.width - addButtonWidth - avatarSpacing).coerceAtLeast(minLabelWidth)
        val labelWidth = (availableWidth / contacts.size).coerceIn(minLabelWidth, maxLabelWidth)
        val backgroundColors =
            intArrayOf(
                MaterialColors.getColor(binding.root, com.google.android.material.R.attr.colorSurface),
                MaterialColors.getColor(binding.root, com.google.android.material.R.attr.colorSurfaceContainerLow),
            )
        contacts.forEachIndexed { index, username ->
            val colorRoles = harmonizedIdentityColors(requireContext(), username)
            val avatarColor = colorRoles.accentContainer
            val initialColor = colorRoles.onAccentContainer
            val labelColor = readableUsernameColor(colorRoles.accent, backgroundColors)
            val avatar =
                TextView(requireContext()).apply {
                    text = username.take(1).uppercase()
                    contentDescription = username
                    gravity = Gravity.CENTER
                    setTextColor(initialColor)
                    textSize = 21f
                    background =
                        GradientDrawable().apply {
                            shape = GradientDrawable.OVAL
                            setColor(avatarColor)
                        }
                }
            val label =
                TextView(requireContext()).apply {
                    text = username
                    gravity = Gravity.CENTER
                    maxLines = 1
                    ellipsize = TextUtils.TruncateAt.END
                    setTextColor(labelColor)
                    textSize = 12f
                }
            val person =
                LinearLayout(requireContext()).apply {
                    gravity = Gravity.CENTER_HORIZONTAL
                    orientation = LinearLayout.VERTICAL
                    contentDescription = getString(R.string.share_with_named_user, username)
                    isClickable = true
                    isFocusable = true
                    setOnClickListener { showInviteForm(username) }
                    addView(avatar, LinearLayout.LayoutParams(avatarSize, avatarSize))
                    addView(
                        label,
                        LinearLayout.LayoutParams(labelWidth, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
                            topMargin = labelSpacing
                        },
                    )
                }
            binding.shareFileAvatarList.addView(
                person,
                LinearLayout.LayoutParams(labelWidth, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
                    if (index > 0) marginStart = avatarSpacing
                },
            )
        }
    }

    private fun updateSharedChips() {
        binding.shareFileSharedSection.isVisible = recipients.isNotEmpty()
        val list = binding.shareFileSharedList
        list.removeAllViews()

        recipients.forEach { recipient ->
            val username = recipient.username
            val inheritedFrom = recipient.inheritedFrom
            val chip = ShareRecipientChipBinding.inflate(layoutInflater, list, false).root
            chip.text = inheritedFrom?.let { getString(R.string.access_via_folder, username, it) } ?: username
            if (recipient.removable) {
                chip.isCloseIconVisible = true
                chip.closeIconContentDescription = getString(R.string.remove_access_for_user, username)
                chip.setOnCloseIconClickListener { confirmUnshare(username) }
                chip.setOnClickListener { showRemoveForm(username) }
            }
            list.addView(chip)
        }
    }

    private fun readableUsernameColor(
        accent: Int,
        backgrounds: IntArray,
    ): Int {
        if (backgrounds.all { ColorUtils.calculateContrast(accent, it) >= 4.5 }) return accent

        val dark = backgrounds.minOf { ColorUtils.calculateContrast(Color.BLACK, it) }
        val light = backgrounds.minOf { ColorUtils.calculateContrast(Color.WHITE, it) }
        val target = if (dark > light) Color.BLACK else Color.WHITE
        var low = 0f
        var high = 1f
        var readable = target
        repeat(12) {
            val blend = (low + high) / 2f
            val candidate = ColorUtils.blendARGB(accent, target, blend)
            if (backgrounds.all { ColorUtils.calculateContrast(candidate, it) >= 4.5 }) {
                readable = candidate
                high = blend
            } else {
                low = blend
            }
        }
        return readable
    }

    private fun confirmUnshare(username: String) {
        if (!binding.shareFileAddUser.isEnabled || unshareConfirmation?.isShowing == true) return

        unshareConfirmation =
            MaterialAlertDialogBuilder(requireContext())
                .setTitle(getString(R.string.confirm_unshare_with, username))
                .setNegativeButton(R.string.cancel, null)
                .setPositiveButton(R.string.unshare) { _, _ -> submitAccessChange(username) }
                .show()
    }

    private fun submitAccessChange(recipientToRemove: String? = removingUsername) {
        if (!binding.shareFileAddUser.isEnabled) return

        val removing = recipientToRemove != null
        val username =
            recipientToRemove ?: binding.shareFileUsername.text
                ?.toString()
                ?.trim()
                .orEmpty()
        if (username.isEmpty()) {
            binding.shareFileUsernameLayout.error = getString(R.string.no_username)
            return
        }
        binding.shareFileUsernameLayout.error = null
        binding.shareFileErrorContainer.isVisible = false

        val mode =
            when (binding.shareFileAccessMode.text.toString()) {
                getString(R.string.share_mode_write) -> ShareMode.Write
                else -> ShareMode.Read
            }

        binding.shareFileAddUser.isEnabled = false
        binding.shareFileBack.isEnabled = false
        binding.shareFileUsername.isEnabled = false
        binding.shareFileAccessMode.isEnabled = false
        isCancelable = false
        viewLifecycleOwner.lifecycleScope.launch {
            try {
                withContext(Dispatchers.IO) {
                    if (removing) {
                        Lb.unshareFile(fileId, username)
                    } else {
                        Lb.shareFile(fileId, username, mode == ShareMode.Write)
                    }
                    FileMetadataStore.requestRefresh()
                    fileTreeViewModel._notifyUpdateFilesUI.postValue(UpdateFilesUI.RequestSync)
                }
                binding.shareFileUsername.text?.clear()
                showMainSheet()
                showSuccessSnackbar(
                    getString(if (removing) R.string.access_removed_for_user else R.string.shared_with, username),
                    offerLink = !removing,
                )
            } catch (err: LbError) {
                showError(err)
            } finally {
                _binding?.let {
                    it.shareFileAddUser.isEnabled = true
                    it.shareFileBack.isEnabled = true
                    it.shareFileUsername.isEnabled = removingUsername == null
                    it.shareFileAccessMode.isEnabled = true
                }
                isCancelable = true
            }
        }
    }

    private fun showError(error: LbError) {
        val message =
            if (error.kind == LbEC.Unexpected) {
                Timber.e("Unexpected error changing file access: %s\n%s", error.msg, error.trace)
                getString(R.string.unexpected_error)
            } else {
                error.msg
            }
        if (binding.shareFileInviteForm.isVisible) {
            binding.shareFileErrorMessage.text = message
            binding.shareFileErrorContainer.isVisible = true
        } else {
            Snackbar.make(binding.root, message, Snackbar.LENGTH_LONG).show()
        }
    }

    private fun showSuccessSnackbar(
        message: String,
        offerLink: Boolean = false,
    ) {
        Snackbar
            .make(binding.root, message, Snackbar.LENGTH_SHORT)
            .apply {
                if (offerLink) setAction(R.string.copy_link) { copyLockbookLink() }
            }.show()
    }

    private fun copyLockbookLink() {
        runCatching {
            val currentContext = context ?: return
            val clipboard = currentContext.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            clipboard.setPrimaryClip(
                ClipData.newPlainText(currentContext.getString(R.string.copy_lockbook_link), Lb.getFileLinkUrl(fileId)),
            )
        }.onFailure(::showUnexpectedError)
    }

    private fun showUnexpectedError(error: Throwable) {
        Timber.e(error, "Unable to share Lockbook link")
        showSuccessSnackbar(getString(R.string.unexpected_error))
    }
}
