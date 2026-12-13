@file:Suppress("ktlint:standard:no-wildcard-imports")

package app.lockbook.screen

import android.content.Intent
import android.graphics.Color
import android.graphics.Rect
import android.os.Bundle
import android.view.GestureDetector
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import androidx.activity.BackEventCompat
import androidx.activity.OnBackPressedCallback
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.activity.viewModels
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.GravityCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.children
import androidx.core.view.doOnLayout
import androidx.core.view.forEach
import androidx.core.view.isVisible
import androidx.core.view.updatePadding
import androidx.fragment.app.*
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.asLiveData
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.repeatOnLifecycle
import androidx.recyclerview.widget.RecyclerView
import app.lockbook.App
import app.lockbook.R
import app.lockbook.billing.BillingEvent
import app.lockbook.databinding.ActivityMainScreenBinding
import app.lockbook.model.*
import app.lockbook.ui.*
import app.lockbook.util.*
import com.google.android.material.button.MaterialButton
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.google.android.material.textview.MaterialTextView
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import net.lockbook.Lb
import net.lockbook.LbError
import timber.log.Timber
import java.io.File
import java.lang.ref.WeakReference

class MainScreenActivity : AppCompatActivity() {
    private var _binding: ActivityMainScreenBinding? = null
    val binding get() = _binding!!
    private lateinit var workspaceShell: AdaptiveWorkspaceShell
    private lateinit var fileSelectionBottomBarController: FileSelectionBottomBarController

    private var isFileSelectionActive = false
    private var isBottomNavigationHidden = false

    private val fileSelectionBottomBarView: View
        get() = binding.fileSelectionBottomBar.root

    internal val fileActionSnackbarAnchorView: View
        get() = binding.createFileFab

    private val alertModel by lazy {
        AlertModel(WeakReference(this))
    }

    companion object {
        private const val SIDEBAR_SEARCH_FRAGMENT_TAG = "SidebarSearch"
        private const val FILES_FRAGMENT_TAG = "Files"
        private const val RECENT_FILES_FRAGMENT_TAG = "RecentFiles"
        private const val PENDING_SHARES_FRAGMENT_TAG = "PendingShares"
        private const val CREATE_LINK_FRAGMENT_TAG = "CreateLink"
        private const val WORKSPACE_FRAGMENT_TAG = "Workspace"
    }

    private val fragmentFinishedCallback =
        object : FragmentManager.FragmentLifecycleCallbacks() {
            override fun onFragmentDestroyed(
                fm: FragmentManager,
                f: Fragment,
            ) {
                val filesFragment = currentFilesFragment()

                when (f) {
                    is MoveFileDialogFragment,
                    is RenameFileDialogFragment,
                    -> {
                        fileTreeViewModel.reloadFiles()
                    }

                    is CreateFileDialogFragment -> {
                        filesFragment?.onNewFileCreated(f.newFile)
                    }

                    is FileInfoDialogFragment -> {}

                    is DeleteFilesDialogFragment -> {
                        fileTreeViewModel.reloadFiles()
                    }
                }
                if (f is MoveFileDialogFragment ||
                    f is RenameFileDialogFragment ||
                    f is FileInfoDialogFragment ||
                    f is DeleteFilesDialogFragment
                ) {
                    filesFragment?.unselectFiles()
                }
            }
        }

    private val onExport =
        registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
            val destination = result.data?.data
            if (result.resultCode != RESULT_OK || destination == null) {
                finishExport()
                return@registerForActivityResult
            }

            fileOperations.export(destination, application.contentResolver, cacheDir)
        }

    val mainScreenModel: MainScreenViewModel by viewModels()
    val workspaceModel: WorkspaceViewModel by viewModels()
    private val fileOperations: FileOperationsViewModel by viewModels()
    private val fileSelectionModel: FileSelectionViewModel by viewModels()

    private val fileTreeViewModel: FileTreeViewModel by viewModels()
    private val recentsFilter: RecentsFilterViewModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val launchFileId =
            if (savedInstanceState == null && intent.action == Intent.ACTION_VIEW) {
                parseOpenLink(intent, coldStart = true) ?: return
            } else {
                null
            }

        recentsFilter.observeContacts(fileTreeViewModel.sharingContacts)

        enableEdgeToEdge(
            navigationBarStyle =
                SystemBarStyle.auto(
                    Color.TRANSPARENT,
                    Color.TRANSPARENT,
                ),
        )

        _binding = ActivityMainScreenBinding.inflate(layoutInflater)
        setContentView(binding.root)
        binding.bottomNavigation.doOnLayout { navigation ->
            val layoutParams = binding.homeFabStack.layoutParams as ViewGroup.MarginLayoutParams
            layoutParams.bottomMargin += navigation.height
            binding.homeFabStack.layoutParams = layoutParams
        }
        ViewCompat.setOnApplyWindowInsetsListener(fileSelectionBottomBarView) { view, windowInsets ->
            view.updatePadding(
                bottom = windowInsets.getInsets(WindowInsetsCompat.Type.navigationBars()).bottom,
            )
            windowInsets
        }
        fileSelectionBottomBarController =
            FileSelectionBottomBarController(
                root = fileSelectionBottomBarView,
                onAction = ::dispatchFileSelectionAction,
                onClearSelection = fileSelectionModel::clear,
                onVisibilityChanged = ::setFileSelectionActive,
            )
        binding.createFileFab.setOnClickListener {
            val parentId = fileTreeViewModel.fileModel?.parent?.id ?: return@setOnClickListener
            mainScreenModel.launchTransientScreen(
                TransientScreen.Create(parentId),
            )
        }
        binding.toggleDetailsFab.setOnClickListener {
            if (!isFileSelectionActive) mainScreenModel.navigate(MainNavigationAction.FocusDetail)
        }
        workspaceShell = binding.workspaceShell
        binding.metadataRetry.setOnClickListener { FileMetadataStore.requestRefresh() }
        FileMetadataStore.loadState.asLiveData().observe(this) { state ->
            val initialLoad = FileMetadataStore.snapshots.value == null
            binding.metadataLoadingOverlay.isVisible = initialLoad
            binding.metadataLoadingProgress.isVisible = state == MetadataLoadState.Loading
            binding.metadataRetry.isVisible = state is MetadataLoadState.Failed
            binding.metadataLoadingMessage.text =
                if (state is MetadataLoadState.Failed) state.error.msg else getString(R.string.metadata_loading)
        }
        setUpSearch()
        setUpNavigationDrawer()
        workspaceShell.setOnModeChangedListener { mode ->
            window?.setSoftInputMode(
                if (mode == WorkspaceShellMode.SidebarOnly) {
                    WindowManager.LayoutParams.SOFT_INPUT_ADJUST_PAN
                } else {
                    WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING
                },
            )
            updateDetailFabVisibility()
            (supportFragmentManager.findFragmentByTag(WORKSPACE_FRAGMENT_TAG) as? WorkspaceFragment)
                ?.let { workspaceFragment ->
                    if (mode != WorkspaceShellMode.SidebarOnly) workspaceFragment.finishPendingTabClose()
                    workspaceFragment.updateRestoreSplitButtonVisibility(mode == WorkspaceShellMode.DetailOnly)
                    workspaceFragment.updateWorkspaceSearchButtonVisibility(mode != WorkspaceShellMode.Split)
                }
        }
        ensureWorkspaceFragment()

        ThemeMode.affirmThemeModeFromSaved(baseContext)

        subscribeToLbEvents()

        supportFragmentManager.registerFragmentLifecycleCallbacks(
            fragmentFinishedCallback,
            false,
        )

        (application as App).billingClientLifecycle.apply {
            this@MainScreenActivity.lifecycle.addObserver(this)
            billingEvent.observe(this@MainScreenActivity) { billingEvent ->
                when (billingEvent) {
                    BillingEvent.SuccessfulPurchase -> {
                        handleMainUiEffect(MainUiEffect.ShowSubscriptionConfirmed)
                    }

                    is BillingEvent.GooglePlayPurchase -> {
                        mainScreenModel.confirmSubscription(billingEvent.purchaseToken, billingEvent.accountId)
                    }

                    is BillingEvent.NotifyError -> {
                        alertModel.notifyError(billingEvent.error)
                    }

                    is BillingEvent.NotifyUnrecoverableError -> {
                        alertModel.notifyBasicError()
                    }

                    is BillingEvent.NotifyErrorMsg -> {
                        alertModel.notify(billingEvent.error)
                    }
                }.exhaustive
            }
        }

        mainScreenModel.launchActivityScreen.observe(
            this,
        ) { screen ->
            when (screen) {
                is ActivityScreen.Settings -> {
                    val intent = Intent(applicationContext, SettingsActivity::class.java)

                    if (screen.scrollToPreference != null) {
                        intent.putExtra(SettingsFragment.SCROLL_TO_PREFERENCE_KEY, screen.scrollToPreference)
                    }

                    startActivity(intent)
                }

                null -> {}
            }
        }

        mainScreenModel.launchTransientScreen.observe(
            this,
        ) { screen ->
            when (screen) {
                is TransientScreen.Create -> {
                    CreateFileBottomSheetFragment
                        .newInstance(
                            initialParentId = screen.parentId,
                            focusedFolderId = fileTreeViewModel.fileModel?.parent?.id,
                        ).show(
                            supportFragmentManager,
                            CreateFileBottomSheetFragment.TAG,
                        )
                }

                is TransientScreen.Info -> {
                    FileInfoDialogFragment.newInstance(screen.file).show(
                        supportFragmentManager,
                        FileInfoDialogFragment.TAG,
                    )
                }

                is TransientScreen.Share -> {
                    ShareFileBottomSheetFragment.newInstance(screen.file).show(
                        supportFragmentManager,
                        ShareFileBottomSheetFragment.TAG,
                    )
                }

                is TransientScreen.Move -> {
                    MoveFileDialogFragment.newInstance(screen.files.map { it.id }).show(
                        supportFragmentManager,
                        MoveFileDialogFragment.TAG,
                    )
                }

                is TransientScreen.Rename -> {
                    RenameFileDialogFragment.newInstance(screen.file).show(
                        supportFragmentManager,
                        RenameFileDialogFragment.TAG,
                    )
                }

                is TransientScreen.Delete -> {
                    DeleteFilesDialogFragment.newInstance(screen.files).show(
                        supportFragmentManager,
                        DeleteFilesDialogFragment.DELETE_FILES_DIALOG_FRAGMENT,
                    )
                }
            }.exhaustive
        }

        mainScreenModel.mainUiEffect.observe(
            this,
        ) { effect ->
            handleMainUiEffect(effect)
        }

        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                launch {
                    fileOperations.exporting.collect(::renderExport)
                }
                launch {
                    mainScreenModel.navigationState.collect(::renderNavigation)
                }
                launch {
                    mainScreenModel.documentOpenRequests.collect(::openDocument)
                }
                launch {
                    fileSelectionModel.uiState.collect(fileSelectionBottomBarController::render)
                }
            }
        }

        onBackPressedDispatcher.addCallback(
            this,
            object : OnBackPressedCallback(true) {
                override fun handleOnBackPressed() {
                    if (binding.mainDrawer.isDrawerOpen(GravityCompat.START)) {
                        binding.mainDrawer.closeDrawer(GravityCompat.START)
                        return
                    }

                    // the outline sheet closes before anything navigates
                    if (workspaceModel.outlineOpen.value == true) {
                        workspaceModel.requestWorkspaceBack()
                        return
                    }

                    if (mainScreenModel.navigate(MainNavigationAction.Back)) {
                        return
                    }

                    if (workspaceShell.isDetailVisible) {
                        workspaceModel.requestWorkspaceBack()
                    } else if (shouldExitFromCurrentSidebar()) {
                        isEnabled = false // Disable this callback to allow normal back behavior
                        onBackPressedDispatcher.onBackPressed()
                    }
                }

                override fun handleOnBackStarted(backEvent: BackEventCompat) {
                    if (workspaceShell.isDetailVisible) {
                        workspaceModel.notifyBackGestureStarted()
                    }
                    super.handleOnBackStarted(backEvent)
                }
            },
        )

        binding.bottomNavigation.setOnItemSelectedListener { item ->
            if (isFileSelectionActive) return@setOnItemSelectedListener false
            val destination =
                when (item.itemId) {
                    R.id.filesListFragment -> SidebarRoot.Files
                    R.id.recentFilesFragment -> SidebarRoot.Recents
                    R.id.pendingSharesFragment -> SidebarRoot.PendingShares
                    else -> return@setOnItemSelectedListener false
                }
            setBottomNavigationHidden(hidden = false)
            mainScreenModel.navigate(MainNavigationAction.SelectSidebar(destination))
            true
        }
        binding.bottomNavigation.setOnItemReselectedListener { item ->
            if (!isFileSelectionActive && item.itemId == R.id.filesListFragment) {
                (maybeGetFilesFragment() as? FilesListFragment)?.let { filesFragment ->
                    if (filesFragment.navigateToRoot()) {
                        binding.bottomNavigation.performHapticFeedback(HapticFeedbackConstants.CLOCK_TICK)
                    }
                }
            }
        }

        launchFileId?.let { openLinkedFile(it, intent.dataString?.let(OpenLinkParser::heading)) }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        if (intent.action == Intent.ACTION_VIEW) {
            parseOpenLink(intent, coldStart = false)?.let {
                openLinkedFile(it, intent.dataString?.let(OpenLinkParser::heading))
            }
        }
    }

    private fun parseOpenLink(
        intent: Intent,
        coldStart: Boolean,
    ): String? {
        val fileId = intent.dataString?.let(OpenLinkParser::parse)
        if (fileId == null) {
            MaterialAlertDialogBuilder(this)
                .setMessage(R.string.invalid_lockbook_link)
                .setPositiveButton(android.R.string.ok) { _, _ -> if (coldStart) finish() }
                .setOnCancelListener { if (coldStart) finish() }
                .show()
            return null
        }

        try {
            AccountStore.load()
        } catch (_: LbError) {
            if (coldStart) finish()
            return null
        }

        return fileId
    }

    private fun openLinkedFile(
        fileId: String,
        heading: String?,
    ) {
        lifecycleScope.launch {
            try {
                val snapshot = FileMetadataStore.awaitLoaded()
                if (snapshot.idsAndFiles.containsKey(fileId)) {
                    workspaceModel.openFile(
                        OpenFileRequest(
                            id = fileId,
                            newFile = false,
                            presentation = OpenFilePresentation.ShowDetail,
                            heading = heading,
                        ),
                    )
                    mainScreenModel.navigate(MainNavigationAction.FocusDetail)
                } else {
                    alertModel.notify(getString(R.string.open_link_not_found))
                }
            } catch (error: LbError) {
                alertModel.notifyError(error)
            }
        }
    }

    private fun renderExport(state: ExportState) {
        renderFileOperationProgress()
        when (state) {
            ExportState.Idle -> {
                Unit
            }

            ExportState.Preparing, ExportState.Copying -> {
                Unit
            }

            is ExportState.ChooseDestination -> {
                fileOperations.takeExportPickerRequest()?.let(::launchExportChooser)
            }

            ExportState.AwaitingDestination -> {
                Unit
            }

            ExportState.NoDocuments -> {
                finishExport()
                alertModel.notify(getString(R.string.export_no_documents))
            }

            is ExportState.Failed -> {
                finishExport()
                if (state.error != null) {
                    alertModel.notifyError(state.error)
                } else {
                    alertModel.notify(getString(R.string.export_failed))
                }
            }

            is ExportState.Complete -> {
                val result = state.result
                finishExport()
                val message =
                    when {
                        result.succeeded -> resources.getQuantityString(R.plurals.exported_files, result.saved, result.saved)
                        result.saved > 0 -> getString(R.string.export_partially_failed, result.saved, result.total)
                        else -> getString(R.string.export_failed)
                    }
                alertModel.notify(message)
            }
        }
    }

    private val outsideSelectionTap by lazy {
        GestureDetector(
            this,
            object : GestureDetector.SimpleOnGestureListener() {
                override fun onSingleTapUp(e: MotionEvent): Boolean = isOutsideSelection(e)
            },
        )
    }
    private var trackingOutsideTap = false

    private fun isOutsideSelection(event: MotionEvent): Boolean {
        val bounds = Rect()

        fun View.containsTap() = getGlobalVisibleRect(bounds) && bounds.contains(event.x.toInt(), event.y.toInt())

        if (fileSelectionBottomBarView.containsTap()) return false
        val listId =
            when (fileSelectionModel.uiState.value.source) {
                FileSelectionSource.Files -> R.id.files_list
                FileSelectionSource.Recents -> R.id.recent_files_list
                null -> return false
            }
        val list = binding.filesContainer.findViewById<RecyclerView>(listId) ?: return false
        // With clipToPadding=false a row can still be visible inside the padded area.
        return !list.containsTap() || list.children.none { it.containsTap() }
    }

    override fun dispatchTouchEvent(event: MotionEvent): Boolean {
        if (event.actionMasked == MotionEvent.ACTION_DOWN) {
            trackingOutsideTap = isFileSelectionActive && isOutsideSelection(event)
        }
        if (trackingOutsideTap) {
            val tapped = outsideSelectionTap.onTouchEvent(event)
            if (event.actionMasked == MotionEvent.ACTION_UP || event.actionMasked == MotionEvent.ACTION_CANCEL) {
                trackingOutsideTap = false
            }
            if (tapped && event.actionMasked == MotionEvent.ACTION_UP) {
                // Cancel the underlying click so the first tap only exits selection mode.
                val cancel = MotionEvent.obtain(event)
                cancel.action = MotionEvent.ACTION_CANCEL
                super.dispatchTouchEvent(cancel)
                cancel.recycle()
                fileSelectionModel.clear()
                return true
            }
        }
        return super.dispatchTouchEvent(event)
    }

    internal fun setFileSelectionActive(isActive: Boolean) {
        isFileSelectionActive = isActive
        if (isActive) setBottomNavigationHidden(hidden = false)
        binding.sidebarSearchBar.isEnabled = !isActive
        binding.bottomNavigation.isEnabled = !isActive
        binding.bottomNavigation.menu.forEach { item ->
            item.isEnabled = !isActive
        }
        binding.toggleDetailsFab.isEnabled = !isActive
    }

    internal fun showBottomNavigation() {
        setBottomNavigationHidden(hidden = false)
    }

    internal fun configureBottomNavigationFor(
        recyclerView: RecyclerView,
        selectionSource: FileSelectionSource? = null,
        onNavigationHeight: (Int) -> Unit,
    ) {
        recyclerView.addOnScrollListener(
            object : RecyclerView.OnScrollListener() {
                override fun onScrolled(
                    recyclerView: RecyclerView,
                    dx: Int,
                    dy: Int,
                ) {
                    val selection = fileSelectionModel.uiState.value
                    if (selection.isActive && selection.source == selectionSource) {
                        fileSelectionBottomBarController.onListScrolled(dy)
                    } else if (!isFileSelectionActive && dy != 0) {
                        setBottomNavigationHidden(hidden = dy > 0)
                    }
                }
            },
        )
        binding.bottomNavigation.doOnLayout { navigation -> onNavigationHeight(navigation.height) }
    }

    private fun setBottomNavigationHidden(hidden: Boolean) {
        if (isBottomNavigationHidden == hidden) return
        isBottomNavigationHidden = hidden

        val navigation = binding.bottomNavigation
        val targetTranslation = if (hidden) navigation.height.toFloat() else 0f
        val fabTargetTranslation = targetTranslation * CREATE_FAB_NAVIGATION_TRANSLATION_RATIO
        navigation.animate().cancel()
        binding.homeFabStack.animate().cancel()
        if (!navigation.isLaidOut) {
            navigation.translationY = targetTranslation
            binding.homeFabStack.translationY = fabTargetTranslation
        } else {
            navigation
                .animate()
                .translationY(targetTranslation)
                .setDuration(BOTTOM_NAVIGATION_ANIMATION_DURATION)
                .start()
            binding.homeFabStack
                .animate()
                .translationY(fabTargetTranslation)
                .setDuration(BOTTOM_NAVIGATION_ANIMATION_DURATION)
                .start()
        }
    }

    private fun dispatchFileSelectionAction(
        action: FileSelectionAction,
        files: List<net.lockbook.File>,
    ) {
        when (val fragment = currentFilesFragment()) {
            is FilesListFragment -> fragment.dispatchSelectionAction(action, files)
            is RecentFilesFragment -> fragment.dispatchSelectionAction(action, files)
            else -> Unit
        }
    }

    fun openNavigationDrawer() {
        binding.mainDrawer.openDrawer(GravityCompat.START)
    }

    private fun setUpSearch() {
        binding.sidebarSearchBar.setNavigationOnClickListener {
            if (!isFileSelectionActive) openNavigationDrawer()
        }
        configureSidebarSearchLauncher()
        updateDetailFabVisibility()
    }

    internal fun configureSidebarSearchLauncher() {
        binding.sidebarSearchBar.setOnClickListener {
            if (!isFileSelectionActive) {
                mainScreenModel.navigate(MainNavigationAction.OpenSearch(SearchPresentation.SidebarMorph))
            }
        }
    }

    private fun updateDetailFabVisibility() {
        binding.toggleDetailsFab.isVisible = !isFocusingDetail()
    }

    private fun setUpNavigationDrawer() {
        val header = binding.navigationView.getHeaderView(0)
        val lastSynced = header.findViewById<MaterialTextView>(R.id.filesListLastSynced)
        val localDirty = header.findViewById<MaterialTextView>(R.id.filesListLocalDirty)
        val serverDirty = header.findViewById<MaterialTextView>(R.id.filesListServerDirty)
        var localDirtyCount = 0
        var serverDirtyCount = 0

        fun updateDirtyFileStatuses() {
            localDirty.isVisible = localDirtyCount != 0
            serverDirty.isVisible = serverDirtyCount != 0
        }

        updateDirtyFileStatuses()
        fileTreeViewModel.syncStatus.observe(this) {
            lastSynced.text = getString(R.string.last_sync, it)
        }
        fileTreeViewModel.dirtyLocally.observe(this) {
            localDirtyCount = it.size
            localDirty.text =
                resources.getQuantityString(R.plurals.files_to_push, localDirtyCount, localDirtyCount)
            updateDirtyFileStatuses()
        }
        fileTreeViewModel.pushingFiles.observe(this) {
            serverDirtyCount = it.size
            serverDirty.text =
                resources.getQuantityString(R.plurals.files_to_pull, serverDirtyCount, serverDirtyCount)
            updateDirtyFileStatuses()
        }

        header.findViewById<MaterialButton>(R.id.set_theme).setOnClickListener {
            var selected = ThemeMode.getSavedThemeIndex(this)

            MaterialAlertDialogBuilder(this)
                .setTitle("Choose your theme")
                .setSingleChoiceItems(ThemeMode.getThemeModes(this), selected) { _, new ->
                    selected = new
                }.setPositiveButton("Apply") { _, _ ->
                    ThemeMode.saveAndSetThemeIndex(this, selected)
                }.setNegativeButton(R.string.cancel) { dialog, _ ->
                    dialog.dismiss()
                }.show()
        }

        header.findViewById<MaterialButton>(R.id.launch_settings).setOnClickListener {
            mainScreenModel.launchActivityScreen(ActivityScreen.Settings())
            binding.mainDrawer.closeDrawer(GravityCompat.START)
        }
    }

    override fun onResume() {
        super.onResume()
        intent.extras?.getString(ShareReceiverActivity.IMPORTED_FILE_KEY)?.let { dest ->
            mainScreenModel.navigate(MainNavigationAction.OpenDocument(dest, newFile = false))
            intent.removeExtra(ShareReceiverActivity.IMPORTED_FILE_KEY)
        }
    }

    private fun handleMainUiEffect(effect: MainUiEffect) {
        when (effect) {
            is MainUiEffect.NotifyError -> {
                alertModel.notifyError(effect.error)
            }

            MainUiEffect.ShowSubscriptionConfirmed -> {
                alertModel.notifySuccessfulPurchaseConfirm()
            }
        }
    }

    fun isFocusingDetail(): Boolean = workspaceShell.isDetailOnly

    fun isShowingSplit(): Boolean = workspaceShell.isSplit

    private fun renderNavigation(state: MainNavigationState) {
        renderSidebar(state.sidebar)
        renderPaneIntent(state.paneIntent)
        renderSearchOverlay(state.searchOverlay)
    }

    private fun openDocument(request: MainNavigationAction.OpenDocument) {
        workspaceModel.openFile(
            OpenFileRequest(
                id = request.id,
                newFile = request.newFile,
                closeDetailOnBack = request.closeDetailOnBack,
                presentation = OpenFilePresentation.Preserve,
            ),
        )
    }

    private fun renderPaneIntent(intent: PaneIntent) {
        when (intent) {
            PaneIntent.Automatic -> workspaceShell.showAutomatic()
            PaneIntent.Sidebar -> workspaceShell.showSidebar()
            PaneIntent.Detail -> workspaceShell.showDetail()
            PaneIntent.FocusDetail -> workspaceShell.focusDetail()
            PaneIntent.SplitOrSidebar -> workspaceShell.showSplitOrSidebar()
        }
    }

    private fun renderSidebar(destination: SidebarDestination) {
        val targetTag =
            when (destination) {
                SidebarDestination.Files -> FILES_FRAGMENT_TAG
                SidebarDestination.Recents -> RECENT_FILES_FRAGMENT_TAG
                SidebarDestination.PendingShares -> PENDING_SHARES_FRAGMENT_TAG
                is SidebarDestination.CreateLink -> CREATE_LINK_FRAGMENT_TAG
            }
        val existingTarget =
            supportFragmentManager.findFragmentByTag(targetTag)?.takeUnless { fragment ->
                destination is SidebarDestination.CreateLink &&
                    fragment.arguments?.getString(CreateLinkFragment.CREATE_LINK_FILE_ID_KEY) != destination.fileId
            }
        val target =
            existingTarget
                ?: when (destination) {
                    SidebarDestination.Files -> {
                        FilesListFragment()
                    }

                    SidebarDestination.Recents -> {
                        RecentFilesFragment()
                    }

                    SidebarDestination.PendingShares -> {
                        PendingSharesFragment()
                    }

                    is SidebarDestination.CreateLink -> {
                        CreateLinkFragment().apply {
                            arguments =
                                Bundle().apply {
                                    putString(CreateLinkFragment.CREATE_LINK_FILE_ID_KEY, destination.fileId)
                                }
                        }
                    }
                }
        val sidebarFragments = supportFragmentManager.fragments.filter { it.id == R.id.files_container }

        supportFragmentManager.commitNow {
            setReorderingAllowed(true)
            sidebarFragments.forEach { fragment ->
                when {
                    fragment === target -> {
                        show(fragment)
                        setMaxLifecycle(fragment, Lifecycle.State.RESUMED)
                    }

                    fragment.tag == FILES_FRAGMENT_TAG ||
                        fragment.tag == RECENT_FILES_FRAGMENT_TAG ||
                        fragment.tag == PENDING_SHARES_FRAGMENT_TAG
                    -> {
                        hide(fragment)
                        setMaxLifecycle(fragment, Lifecycle.State.STARTED)
                    }

                    else -> {
                        remove(fragment)
                    }
                }
            }

            if (!target.isAdded) {
                add(R.id.files_container, target, targetTag)
                setMaxLifecycle(target, Lifecycle.State.RESUMED)
            }
        }

        val rootDestinationId =
            when (destination) {
                SidebarDestination.Files -> {
                    R.id.filesListFragment
                }

                SidebarDestination.Recents -> {
                    R.id.recentFilesFragment
                }

                SidebarDestination.PendingShares -> {
                    R.id.pendingSharesFragment
                }

                is SidebarDestination.CreateLink -> {
                    null
                }
            }
        val showsRootChrome = destination !is SidebarDestination.CreateLink
        binding.sidebarSearchAppBar.isVisible = showsRootChrome
        binding.bottomNavigation.isVisible = showsRootChrome
        binding.homeFabStack.isVisible = showsRootChrome
        rootDestinationId?.let { itemId ->
            if (binding.bottomNavigation.selectedItemId != itemId) {
                binding.bottomNavigation.selectedItemId = itemId
            }
        }
    }

    private fun renderSearchOverlay(searchOverlay: SearchOverlay?) {
        if (searchOverlay != null) {
            ensureSearchFragment(searchOverlay.presentation)
        } else {
            removeSearchFragment()
        }
    }

    private fun ensureSearchFragment(presentation: SearchPresentation) {
        val existing = supportFragmentManager.findFragmentByTag(SIDEBAR_SEARCH_FRAGMENT_TAG)
        if (
            existing?.id == R.id.search_overlay_container &&
            (existing as? SearchDocumentsFragment)?.presentation == presentation
        ) {
            return
        }

        supportFragmentManager.commitNow {
            setReorderingAllowed(true)
            existing?.let(::remove)
            add(
                R.id.search_overlay_container,
                SearchDocumentsFragment.newInstance(presentation),
                SIDEBAR_SEARCH_FRAGMENT_TAG,
            )
        }
    }

    private fun removeSearchFragment() {
        supportFragmentManager
            .findFragmentByTag(SIDEBAR_SEARCH_FRAGMENT_TAG)
            ?.takeIf { it.id == R.id.search_overlay_container }
            ?.let { fragment ->
                supportFragmentManager.commitNow {
                    setReorderingAllowed(true)
                    remove(fragment)
                }
            }
    }

    private fun shouldExitFromCurrentSidebar(): Boolean =
        when (mainScreenModel.navigationState.value.sidebar) {
            SidebarDestination.Files -> {
                maybeGetFilesFragment()?.onBackPressed() ?: true
            }

            SidebarDestination.Recents -> {
                currentFilesFragment()?.onBackPressed() ?: true
            }

            SidebarDestination.PendingShares -> {
                !(
                    (supportFragmentManager.findFragmentByTag(PENDING_SHARES_FRAGMENT_TAG) as? PendingSharesFragment)
                        ?.onBackPressed() ?: false
                )
            }

            is SidebarDestination.CreateLink,
            -> {
                true
            }
        }

    private fun currentFilesFragment(): FilesFragment? =
        when (mainScreenModel.navigationState.value.sidebar) {
            SidebarDestination.Files -> {
                maybeGetFilesFragment()
            }

            SidebarDestination.Recents -> {
                supportFragmentManager.findFragmentByTag(RECENT_FILES_FRAGMENT_TAG) as? RecentFilesFragment
            }

            else -> {
                null
            }
        }

    private fun ensureWorkspaceFragment() {
        if (supportFragmentManager.findFragmentByTag(WORKSPACE_FRAGMENT_TAG) != null) {
            return
        }

        supportFragmentManager.commitNow {
            setReorderingAllowed(true)
            add<WorkspaceFragment>(R.id.detail_container, WORKSPACE_FRAGMENT_TAG)
        }
    }

    private fun launchExportChooser(request: ExportState.ChooseDestination) {
        val intent =
            if (request.singleDocument != null) {
                Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                    addCategory(Intent.CATEGORY_OPENABLE)
                    type = exportMimeType(request.singleDocument.name)
                    putExtra(Intent.EXTRA_TITLE, request.singleDocument.name)
                }
            } else {
                Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
            }
        try {
            onExport.launch(intent)
        } catch (_: android.content.ActivityNotFoundException) {
            fileOperations.exportPickerFailed()
        }
    }

    private fun finishExport() {
        fileOperations.finishExport()
        renderFileOperationProgress()
        currentFilesFragment()?.unselectFiles()
    }

    private fun renderFileOperationProgress() {
        val exporting = fileOperations.exporting.value.let { it == ExportState.Preparing || it == ExportState.Copying }
        binding.progressOverlayMessage.isVisible = exporting
        if (exporting) {
            binding.progressOverlayMessage.setText(R.string.exporting)
            Animate.animateVisibility(binding.progressOverlay, View.VISIBLE, 100, 500)
        } else {
            Animate.animateVisibility(binding.progressOverlay, View.GONE, 0, 500)
        }
    }

    override fun onDestroy() {
        _binding?.bottomNavigation?.animate()?.cancel()
        _binding?.homeFabStack?.animate()?.cancel()
        super.onDestroy()
        supportFragmentManager.unregisterFragmentLifecycleCallbacks(fragmentFinishedCallback)
    }

    fun syncImportAccount() {
        startActivity(Intent(this, ImportAccountActivity::class.java))
        finishAffinity()
    }

    private fun subscribeToLbEvents() {
        lifecycleScope.launch {
            LbEvents.events.collect {
                try {
                    val status = withContext(Dispatchers.IO) { Lb.getStatus() }
                    fileTreeViewModel.hydrateStatusUpdate(status)
                } catch (error: LbError) {
                    Timber.e(error, "Unable to refresh account status.")
                }
            }
        }
    }
}

private const val BOTTOM_NAVIGATION_ANIMATION_DURATION = 160L
private const val CREATE_FAB_NAVIGATION_TRANSLATION_RATIO = 0.8f
