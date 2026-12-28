#if os(iOS)
    import Bridge
    import GameController
    import UIKit
    import UniformTypeIdentifiers

    /// The system text input over the Metal editor. UIKit owns the caret,
    /// handles, loupe, menus, keyboard, and first responder. The editor owns
    /// the text, its layout, and the page scroll, which the page's pan feeds.
    ///
    /// Every touch is decided by a gesture recognizer so UIKit can arbitrate:
    /// no raw touches reach the editor from here. Touches on the editor's
    /// touch targets are declined at hit-test time and go to the page's tap
    /// layer, so UIKit's text gestures never see them.
    final class TextInputView: UIView, UITextInput {
        unowned let mtkView: iOSMTK
        /// Weak: UIKit may keep this view after its page is gone.
        weak var page: TextPage?
        var wsHandle: UnsafeMutableRawPointer? { mtkView.wsHandle }

        private let textInteraction = UITextInteraction(for: .editable)
        private let history = EditorUndoManager()
        private let reorderPress = ReorderPressRecognizer()
        /// Buzzes as a hold lifts something to drag, from where the finger is.
        private lazy var liftHaptic = UIImpactFeedbackGenerator(style: .medium, view: self)
        private lazy var editMenu = UIEditMenuInteraction(delegate: self)
        private var menuForAtom = false
        /// A UIKit tap, loupe drag, or handle drag is writing the selection.
        private var textInteractionActive = false
        /// A selection UIKit wrote itself, not for a person's gesture or our
        /// own command: before deleteBackward it grows the caret this way.
        /// Lives until the next frame.
        private var uikitSelection: TextRange?

        weak var inputDelegate: UITextInputDelegate?
        lazy var tokenizer: UITextInputTokenizer = EditorTokenizer(textInput: self)
        var markedTextStyle: [NSAttributedString.Key: Any]?
        /// The marked range as UIKit set it; the editor paints it.
        private var marked: (lo: Int, hi: Int)? {
            didSet {
                guard let wsHandle else { return }
                let range = marked.map { cRange($0.lo, $0.hi) }
                    ?? CTextRange(none: true, start: cPosition(0), end: cPosition(0))
                ios_set_marked(wsHandle, range)
            }
        }
        /// The editor's find or replace field has focus, per the frame output.
        private var chromeFocused = false
        private var caretCovered = false
        /// Characters of a composition (a swipe-typed word) sent to that
        /// field so far; a revision deletes them first.
        private var chromeMarkedLength = 0
        /// The chat composer with a hardware keyboard: Return sends.
        private var sendOnReturn = false
        /// A link or shortcode completion is open: its arrows and Return
        /// choose from it rather than move the caret or break the line.
        private var completionsOpen = false
        private lazy var readOnlyInteraction = UITextInteraction(for: .nonEditable)
        private var documentEditable = true
        private let noKeyboard = UIView()

        init(mtkView: iOSMTK, page: TextPage) {
            self.mtkView = mtkView
            self.page = page
            super.init(frame: .zero)
            backgroundColor = .clear
            clipsToBounds = true

            history.view = self
            textInteraction.textInput = self
            textInteraction.delegate = self
            addInteraction(textInteraction)
            addInteraction(editMenu)
            addInteraction(UIDropInteraction(delegate: self))
            NotificationCenter.default.addObserver(
                self, selector: #selector(keyboardShown(_:)), name: UIResponder.keyboardDidShowNotification,
                object: nil
            )

            // A hold on a list item or an image with the keyboard down lifts
            // it. It fails at touch-down anywhere else, so no text gesture
            // waits. It sits on the page, so it sees the holds on images that
            // the tap layer takes.
            // it measures where egui's own touches do, the editor's view
            reorderPress.space = mtkView
            reorderPress.canStart = { [weak self] p in
                guard let self, let wsHandle = self.wsHandle, !self.isSoftwareKeyboardUp else {
                    return false
                }
                return ios_reorder_can_start(wsHandle, Float(p.x), Float(p.y))
            }
            reorderPress.start = { [weak self] p in
                guard let self, let wsHandle = self.wsHandle else { return false }
                let lifted = ios_reorder_start(wsHandle, Float(p.x), Float(p.y))
                self.mtkView.requestFrame()
                return lifted
            }
            reorderPress.move = { [weak self] p in
                guard let self, let wsHandle = self.wsHandle else { return }
                ios_reorder_move(wsHandle, Float(p.x), Float(p.y))
                self.mtkView.requestFrame()
            }
            reorderPress.end = { [weak self] p, cancelled in
                guard let self, let wsHandle = self.wsHandle else { return }
                ios_reorder_end(wsHandle, Float(p.x), Float(p.y), cancelled)
                self.mtkView.requestFrame()
            }
            reorderPress.delegate = self
            page.addGestureRecognizer(reorderPress)
            // a hold that lifts an image doesn't also tap it
            page.taps.tap.require(toFail: reorderPress)
            for gesture in textInteraction.gesturesForFailureRequirements {
                gesture.require(toFail: reorderPress)
            }

            for name in [UIResponder.keyboardWillShowNotification, UIResponder.keyboardWillHideNotification] {
                NotificationCenter.default.addObserver(
                    self, selector: #selector(keyboardChanged(_:)), name: name, object: nil
                )
            }
        }

        /// UIKit's selection views keep the first claim on a touch. A touch on
        /// one of the editor's touch targets is declined, so it lands on the page's
        /// tap layer beneath and UIKit's text gestures never see it.
        override func hitTest(_ point: CGPoint, with event: UIEvent?) -> UIView? {
            let hit = super.hitTest(point, with: event)
            guard hit === self, let page else { return hit }
            if !documentEditable, nearSelectionHandle(point) {
                return self
            }
            return page.touchTarget(at: convert(point, to: page)) == 0 ? self : nil
        }

        /// The non-editable interaction's handle views take no touches
        /// themselves, so a handle over a link would be declined as the link.
        private func nearSelectionHandle(_ point: CGPoint) -> Bool {
            guard let handles = selectionDisplay?.handleViews else { return false }
            return handles.contains { handle in
                !handle.isHidden && handle.convert(handle.bounds, to: self).insetBy(dx: -22, dy: -22).contains(point)
            }
        }


        /// The software keyboard is up: first responder, and no hardware keyboard keeps it away.
        var isSoftwareKeyboardUp: Bool {
            isFirstResponder && mtkView.softwareKeyboardInUse
        }

        @available(*, unavailable)
        required init?(coder _: NSCoder) {
            fatalError("init(coder:) has not been implemented")
        }

        override var canBecomeFirstResponder: Bool { true }

        /// The viewport is about to change under a menu, so the menu goes,
        /// as in Notes.
        @objc private func keyboardChanged(_: Notification) {
            guard page != nil else { return }
            dismissEditMenus()
        }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            focusForHardwareKeyboard()
        }

        /// With a hardware keyboard the editor keeps focus, so opening or
        /// switching notes leaves you typing.
        @objc func focusForHardwareKeyboard() {
            guard documentEditable, GCKeyboard.coalesced != nil, window != nil, !isFirstResponder else { return }
            becomeFirstResponder()
        }

        override var inputView: UIView? { documentEditable ? nil : noKeyboard }

        /// UIKit's own question since iOS 18.
        var isEditable: Bool { documentEditable }

        @discardableResult
        override func becomeFirstResponder() -> Bool {
            let result = super.becomeFirstResponder()
            // Focus from code leaves the caret hidden until a tap (FB12622609);
            // Runestone activates the display the same way.
            if result {
                selectionDisplay?.isActivated = !chromeFocused && !caretCovered
                syncKeyboardState()
            }
            return result
        }

        @discardableResult
        override func resignFirstResponder() -> Bool {
            atomMenuPending = false
            commitPendingSelection()
            let result = super.resignFirstResponder()
            if result {
                selectionDisplay?.isActivated = false
                syncKeyboardState()
            }
            return result
        }

        /// UIKit changes focus on its own, as the ✓ button does; the editor
        /// hears of it then, not after a frame that may never come.
        private func syncKeyboardState() {
            // The editor writes to the current tab: a page no longer shown says nothing.
            guard let wsHandle, let page, mtkView.currentWrapper === page else { return }
            update_virtual_keyboard(wsHandle, isFirstResponder && documentEditable)
        }

        // MARK: - Frame output

        /// Apply one frame's output. Only changes the editor made itself are
        /// reported to UIKit; edits UIKit made were applied synchronously.
        func apply(_ output: IOSResponse) {
            uikitSelection = nil
            if pendingSelection != nil, !(page?.touches.touching ?? false) {
                textInteractionActive = false
                commitPendingSelection()
            }
            if output.has_virtual_keyboard_shown {
                if output.virtual_keyboard_shown, !isFirstResponder {
                    becomeFirstResponder()
                } else if !output.virtual_keyboard_shown, isFirstResponder {
                    resignFirstResponder()
                }
            }

            if output.chrome_text_focused != chromeFocused {
                chromeFocused = output.chrome_text_focused
                chromeMarkedLength = 0
                selectionDisplay?.isActivated = !chromeFocused && !caretCovered
                refreshTraits()
            }
            // the editor's popups paint under UIKit's caret: it hides while one covers it
            if output.caret_covered != caretCovered {
                caretCovered = output.caret_covered
                selectionDisplay?.isActivated = !chromeFocused && !caretCovered
            }
            // whichever long press lifted it, the frame says so
            if output.lifted {
                liftHaptic.impactOccurred()
            }
            // The focused field is known only once its document has loaded.
            refreshTraits()
            // One change, the selection pair inside the text pair as
            // `applyHistory` sends it: the keyboard judges the text at
            // textDidChange by the selection it has been told of.
            let changed = output.text_updated || output.selection_updated
            if output.text_updated {
                marked = nil
                inputDelegate?.textWillChange(self)
            }
            if changed {
                inputDelegate?.selectionWillChange(self)
                inputDelegate?.selectionDidChange(self)
            }
            if output.text_updated {
                inputDelegate?.textDidChange(self)
            }

            // Scroll and layout move geometry without UIKit knowing. While
            // UIKit drags a handle or the loupe it places those views itself,
            // and a layout resets the handle it is placing, so then only when
            // the selection's ends moved under them.
            selectionMoved = selectionGeometryMoved()
            if page?.textDragMoving != true || selectionMoved, let display = selectionDisplay {
                display.setNeedsSelectionUpdate()
                display.layoutManagedSubviews()
            }

            syncKeyboardState()
        }

        /// The selection's ends moved on screen this frame: the page scrolled
        /// or the layout shifted under them.
        private(set) var selectionMoved = false
        private var lastSelectionGeometry: [CGRect] = []

        private func selectionGeometryMoved() -> Bool {
            guard let wsHandle else { return false }
            let range = get_selected(wsHandle)
            let now = range.none ? [] : [range.start, range.end].map {
                localRect(cursor_rect_at_position(wsHandle, $0)) ?? .null
            }
            defer { lastSelectionGeometry = now }
            return now != lastSelectionGeometry
        }

        /// A different document is behind this view now.
        func documentReplaced() {
            atomMenuPending = false
            pendingSelection = nil
            textInteractionActive = false
            chromeMarkedLength = 0
            refreshTraits()
            focusForHardwareKeyboard()
            marked = nil
            inputDelegate?.textWillChange(self)
            inputDelegate?.textDidChange(self)
            inputDelegate?.selectionWillChange(self)
            inputDelegate?.selectionDidChange(self)
        }

        private var selectionDisplay: UITextSelectionDisplayInteraction? {
            interactions.lazy.compactMap { $0 as? UITextSelectionDisplayInteraction }.first
        }

        /// After a UIKit edit: lay out now so the next geometry query sees it.
        private func layoutNow() {
            mtkView.layoutFrame()
        }

        // MARK: - Caret taps

        /// The selection when the finger came down, before UIKit's placement.
        private var touchDownSelection: TextRange?
        private var touchDownEditing = false
        /// A touch closes an open menu; that tap opens nothing.
        private var menuWasVisibleAtTouchDown = false
        /// A menu is up, ours or the text interaction's, as far as we know.
        private var menuVisible = false
        private var uikitMenuAsked = false
        private var loupeToken: UUID?

        func touchDown(at pagePoint: CGPoint) {
            // A menu dismissed under a live touch re-routes the touch, and
            // UIKit's drag keeps the dead one: no menu by the time it begins.
            if let page, nearSelectionHandle(convert(pagePoint, from: page)) {
                UIView.performWithoutAnimation { dismissEditMenus() }
            }
            atomMenuPending = false
            touchDownSelection = selectedTextRange as? TextRange
            touchDownEditing = isFirstResponder && documentEditable
            menuWasVisibleAtTouchDown = menuVisible
            menuVisible = false
            uikitMenuAsked = false
            loupeToken = nil
        }

        /// UIKit shows the menu after a long loupe that never moved the
        /// caret, and nothing after a short one, which is what a slow tap on
        /// the caret becomes. A loupe that sets the caret down where it was
        /// gets the menu either way, as in Notes.
        func loupeEnded() {
            guard touchDownEditing, !menuWasVisibleAtTouchDown, let start = touchDownSelection, start.isEmpty
            else { return }
            let token = UUID()
            loupeToken = token
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { [weak self] in
                guard let self, self.loupeToken == token, !self.uikitMenuAsked, !self.menuVisible,
                      !(self.page?.touches.touching ?? false), self.isFirstResponder,
                      let now = self.selectedTextRange as? TextRange, now == start
                else { return }
                self.presentCaretMenu()
            }
        }

        private func presentCaretMenu() {
            guard let range = selectedTextRange as? TextRange, range.isEmpty, let rect = realCaretRect(range.lo)
            else { return }
            menuForAtom = false
            let point = CGPoint(x: rect.midX, y: rect.minY)
            editMenu.presentEditMenu(with: UIEditMenuConfiguration(identifier: nil, sourcePoint: point))
        }

        // MARK: - Atoms

        /// Select the tapped link or image and show its menu; the keyboard
        /// comes with the menu.
        func selectAtom(_ range: TextRange) {
            commitPendingSelection()
            inputDelegate?.selectionWillChange(self)
            selectedTextRange = range
            uikitSelection = nil
            inputDelegate?.selectionDidChange(self)
            let keyboardWasUp = isFirstResponder
            if !keyboardWasUp {
                becomeFirstResponder()
            }
            layoutNow()
            if keyboardWasUp || GCKeyboard.coalesced != nil {
                presentAtomMenu()
            } else {
                // Once the keyboard has risen and the page has scrolled for it.
                atomMenuPending = true
            }
        }

        private var atomMenuPending = false

        @objc private func keyboardShown(_: Notification) {
            guard atomMenuPending else { return }
            atomMenuPending = false
            presentAtomMenu()
        }

        private func presentAtomMenu() {
            guard let range = selectedTextRange, !range.isEmpty else { return }
            let rect = selectionRects(for: range).reduce(CGRect.null) { $0.union($1.rect) }
            guard !rect.isNull else { return }
            menuForAtom = true
            let point = CGPoint(x: rect.midX, y: rect.minY)
            editMenu.presentEditMenu(with: UIEditMenuConfiguration(identifier: nil, sourcePoint: point))
        }

        /// A scroll dismisses the edit menu, as in Notes.
        func dismissEditMenus() {
            let menus = interactions.compactMap { $0 as? UIEditMenuInteraction }
            menus.forEach { $0.dismissMenu() }
            menuForAtom = false
            menuVisible = false
        }

        // MARK: - Hardware keys

        /// Each key has one owner. UIKit's text system takes text keys:
        /// characters, arrows, Return, Tab, and the standard edit chords. The
        /// editor takes its own shortcuts, the keys UIKit ignores, like Home
        /// and End, and the deletes as key commands.
        private var editorKeys = Set<UIKeyboardHIDUsage>()

        override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
            var system = Set<UIPress>()
            for press in presses {
                guard let key = press.key else {
                    system.insert(press)
                    continue
                }
                if isEditorKey(key) {
                    editorKeys.insert(key.keyCode)
                    sendKey(key, pressed: true)
                } else {
                    syncModifier(key, pressed: true)
                    system.insert(press)
                }
            }
            if !system.isEmpty {
                super.pressesBegan(system, with: event)
            }
        }

        override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
            super.pressesEnded(releaseEditorKeys(presses), with: event)
        }

        override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
            super.pressesCancelled(releaseEditorKeys(presses), with: event)
        }

        /// Sends the editor its key-ups; returns the presses UIKit owns.
        private func releaseEditorKeys(_ presses: Set<UIPress>) -> Set<UIPress> {
            presses.filter { press in
                guard let key = press.key else { return true }
                if editorKeys.remove(key.keyCode) != nil {
                    sendKey(key, pressed: false)
                    return false
                }
                syncModifier(key, pressed: false)
                return true
            }
        }

        /// A modifier key's own press or release, so a chord's key-up does
        /// not leave its modifier held in the editor.
        private func syncModifier(_ key: UIKey, pressed: Bool) {
            guard let wsHandle else { return }
            let own: UIKeyModifierFlags
            switch key.keyCode {
            case .keyboardLeftGUI, .keyboardRightGUI: own = .command
            case .keyboardLeftShift, .keyboardRightShift: own = .shift
            case .keyboardLeftControl, .keyboardRightControl: own = .control
            case .keyboardLeftAlt, .keyboardRightAlt: own = .alternate
            default: return
            }
            var mods = key.modifierFlags
            if pressed {
                mods.insert(own)
            } else {
                mods.remove(own)
            }
            ios_key_event(
                wsHandle, key.keyCode.rawValue, mods.contains(.shift), mods.contains(.control),
                mods.contains(.alternate), mods.contains(.command), pressed
            )
            mtkView.requestFrame()
        }

        /// Caret keys are the find field's while it has focus, so UIKit never
        /// moves the note's caret for them.
        private static let findFieldKeys: Set<UIKeyboardHIDUsage> = [
            .keyboardLeftArrow, .keyboardRightArrow, .keyboardUpArrow, .keyboardDownArrow,
            .keyboardHome, .keyboardEnd, .keyboardPageUp, .keyboardPageDown,
        ]

        private func isEditorKey(_ key: UIKey) -> Bool {
            if chromeFocused, Self.findFieldKeys.contains(key.keyCode) {
                return true
            }
            let mods = key.modifierFlags
            let chord = mods.intersection([.shift, .control, .alternate, .command])
            if completionsOpen, chord.isEmpty,
               [.keyboardUpArrow, .keyboardDownArrow, .keyboardReturnOrEnter].contains(key.keyCode) {
                return true
            }
            switch key.keyCode {
            case .keyboardEscape:
                return true
            case .keyboardTab:
                return mods.contains(.shift)
            case .keyboardReturnOrEnter:
                // Return sends in the composer; with Shift it is UIKit's, a newline.
                return sendOnReturn && GCKeyboard.coalesced != nil && !mods.contains(.shift)
            case .keyboardLeftArrow, .keyboardRightArrow:
                // Control-Command-Shift grows or shrinks a selection in code, as on the Mac.
                return chord == [.shift, .control, .command] && marked == nil
            case .keyboardHome, .keyboardEnd, .keyboardPageUp, .keyboardPageDown:
                // UIKit ignores these, except during a composition.
                return marked == nil
            case .keyboardUpArrow, .keyboardDownArrow,
                 .keyboardDeleteOrBackspace, .keyboardDeleteForward,
                 .keyboardLeftShift, .keyboardRightShift, .keyboardLeftControl, .keyboardRightControl,
                 .keyboardLeftAlt, .keyboardRightAlt, .keyboardLeftGUI, .keyboardRightGUI,
                 .keyboardCapsLock:
                return false
            default:
                guard mods.contains(.command) || mods.contains(.control) else { return false }
                let system: Set<UIKeyboardHIDUsage> = [
                    .keyboardA, .keyboardC, .keyboardV, .keyboardX, .keyboardZ, .keyboardW, .keyboardO,
                ]
                if mods.contains(.command), !mods.contains(.control) {
                    // Cmd+Shift+C / X are the editor's (copy rendered, strikethrough)
                    if mods.contains(.shift), [.keyboardC, .keyboardX].contains(key.keyCode) { return true }
                    if system.contains(key.keyCode) { return false }
                    if key.keyCode == .keyboardF, mods.contains(.shift) { return false }
                }
                return true
            }
        }

        private func sendKey(_ key: UIKey, pressed: Bool) {
            guard let wsHandle else { return }
            let mods = key.modifierFlags
            ios_key_event(
                wsHandle, key.keyCode.rawValue, mods.contains(.shift), mods.contains(.control),
                mods.contains(.alternate), mods.contains(.command), pressed
            )
            mtkView.requestFrame()
        }

        /// The system claims these chords before `pressesBegan`.
        override var keyCommands: [UIKeyCommand]? {
            let find = UIKeyCommand(
                input: "f", modifierFlags: .command, action: #selector(findInDocument(_:))
            )
            find.wantsPriorityOverSystemBehavior = true
            // Command-Return sends in the chat composer; unregistered, the
            // system swallows the chord before `pressesBegan`.
            let send = UIKeyCommand(input: "\r", modifierFlags: .command, action: #selector(sendCommand(_:)))
            send.wantsPriorityOverSystemBehavior = true
            return iOSMTK.workspaceBracketKeyCommands() + [find, send] + deleteCommands()
        }

        /// ⌫ and ⌦ with their word and line chords reach the editor as keys,
        /// so its delete rules decide; while text is marked, or the find
        /// field has focus, they stay UIKit's.
        private func deleteCommands() -> [UIKeyCommand] {
            guard marked == nil, !chromeFocused else { return [] }
            let chords: [UIKeyModifierFlags] = [[], .alternate, .command, .shift]
            return [("\u{8}", UIKeyboardHIDUsage.keyboardDeleteOrBackspace), (UIKeyCommand.inputDelete, .keyboardDeleteForward)]
                .flatMap { input, key in
                    chords.map { flags in
                        let command = UIKeyCommand(
                            action: #selector(deleteCommand(_:)), input: input, modifierFlags: flags,
                            propertyList: key.rawValue
                        )
                        command.wantsPriorityOverSystemBehavior = true
                        command.repeatBehavior = .repeatable
                        return command
                    }
                }
        }

        @objc private func deleteCommand(_ command: UIKeyCommand) {
            guard let wsHandle, let key = command.propertyList as? Int else { return }
            let mods = command.modifierFlags
            let (shift, alt, cmd) = (mods.contains(.shift), mods.contains(.alternate), mods.contains(.command))
            ios_key_event(wsHandle, key, shift, false, alt, cmd, true)
            ios_key_event(wsHandle, key, shift, false, alt, cmd, false)
            mtkView.requestFrame()
        }

        @objc private func sendCommand(_: UIKeyCommand) {
            guard let wsHandle, sendOnReturn else { return }
            let key = UIKeyboardHIDUsage.keyboardReturnOrEnter.rawValue
            ios_key_event(wsHandle, key, false, false, false, true, true)
            ios_key_event(wsHandle, key, false, false, false, false, false)
            mtkView.requestFrame()
        }

        @objc private func findInDocument(_: UIKeyCommand) {
            guard let wsHandle else { return }
            show_find(wsHandle)
            mtkView.requestFrame()
        }

        @objc func forwardBracketCommand(_ command: UIKeyCommand) {
            mtkView.forwardBracketCommand(command)
        }

        // MARK: - Undo

        override var undoManager: UndoManager? { history }

        /// Command-Z and shift-command-Z arrive up the responder chain; taken
        /// here so an ancestor's own history does not answer them.
        @objc func undo(_: Any?) {
            applyHistory(redo: false)
        }

        @objc func redo(_: Any?) {
            applyHistory(redo: true)
        }

        /// A change UIKit did not make, so it hears of it around the edit.
        func applyHistory(redo: Bool) {
            commitPendingSelection()
            guard let wsHandle else { return }
            marked = nil
            inputDelegate?.textWillChange(self)
            inputDelegate?.selectionWillChange(self)
            undo_redo(wsHandle, redo)
            layoutNow()
            inputDelegate?.selectionDidChange(self)
            inputDelegate?.textDidChange(self)
        }

        // MARK: - UITextInputTraits

        var autocorrectionType: UITextAutocorrectionType = .default
        var autocapitalizationType: UITextAutocapitalizationType = .sentences
        var spellCheckingType: UITextSpellCheckingType = .default
        var smartQuotesType: UITextSmartQuotesType = .default
        var smartDashesType: UITextSmartDashesType = .default
        var smartInsertDeleteType: UITextSmartInsertDeleteType = .default
        var keyboardType: UIKeyboardType = .default
        var returnKeyType: UIReturnKeyType = .default
        var isSecureTextEntry = false

        /// Traits follow the focused field: a masked secret and the find
        /// field take no suggestions or autocorrect, a single line ends with
        /// Done and find with Search; the note keeps the defaults.
        func refreshTraits() {
            guard let wsHandle else { return }
            let traits = ios_text_traits(wsHandle)
            guard traits.valid else { return }
            let before = traitSummary
            let plain = chromeFocused || traits.secure || traits.completions
            autocorrectionType = plain ? .no : .default
            spellCheckingType = plain ? .no : .default
            smartQuotesType = plain ? .no : .default
            smartDashesType = plain ? .no : .default
            smartInsertDeleteType = plain ? .no : .default
            autocapitalizationType = plain ? .none : .sentences
            isSecureTextEntry = traits.secure
            returnKeyType = traits.single_line ? .done : .default
            sendOnReturn = traits.send_on_return
            completionsOpen = traits.completions
            setEditable(traits.editable)
            if traitSummary != before, isFirstResponder {
                // Outside UIKit's own insert or layout callback, which may be
                // running this frame.
                DispatchQueue.main.async { [weak self] in self?.reloadInputViews() }
            }
        }

        private var traitSummary: [Int] {
            [
                autocorrectionType.rawValue, autocapitalizationType.rawValue, returnKeyType.rawValue,
                isSecureTextEntry ? 1 : 0,
            ]
        }

        /// A read-only note keeps selection and copy, with no caret, no
        /// keyboard, and no reorder.
        private func setEditable(_ editable: Bool) {
            guard editable != documentEditable else { return }
            documentEditable = editable
            if editable {
                removeInteraction(readOnlyInteraction)
                addInteraction(textInteraction)
                for gesture in textInteraction.gesturesForFailureRequirements {
                    gesture.require(toFail: reorderPress)
                }
                // The input session was set up for a read-only view.
                if isFirstResponder {
                    reloadInputViews()
                } else {
                    focusForHardwareKeyboard()
                }
            } else {
                if isFirstResponder {
                    resignFirstResponder()
                }
                removeInteraction(textInteraction)
                readOnlyInteraction.textInput = self
                readOnlyInteraction.delegate = self
                addInteraction(readOnlyInteraction)
            }
            reorderPress.isEnabled = editable
        }

        // MARK: - UIKeyInput

        var hasText: Bool {
            guard let wsHandle else { return false }
            return end_of_document(wsHandle).pos > 0
        }

        func insertText(_ text: String) {
            commitPendingSelection()
            editMenu.dismissMenu()
            guard let wsHandle else { return }
            if chromeFocused {
                // A committed composition replaces what it sent so far.
                for _ in 0..<chromeMarkedLength {
                    backspace(wsHandle)
                }
                chromeMarkedLength = 0
                marked = nil
                text.withCString { insert_text(wsHandle, $0) }
                mtkView.requestFrame()
                return
            }
            let before = selectedTextRange as? TextRange
            if let marked {
                self.marked = nil
                text.withCString { replace_text(wsHandle, cRange(marked.lo, marked.hi), $0) }
            } else {
                text.withCString { insert_text(wsHandle, $0) }
            }
            rememberStaleCaret(before)
            layoutNow()
        }

        /// After a synchronous edit UIKit asks once more for the caret at a
        /// position it held, which the edit moved: answered as the new caret
        /// until UIKit asks for the current one.
        private var staleCarets: [Int] = []

        private func rememberStaleCaret(_ before: TextRange?) {
            guard let before, let now = (selectedTextRange as? TextRange)?.lo else { return }
            staleCarets = [before.lo, before.hi].filter { $0 != now }
        }

        func deleteBackward() {
            commitPendingSelection()
            editMenu.dismissMenu()
            guard let wsHandle else { return }
            let composing = marked != nil
            marked = nil
            let before = selectedTextRange as? TextRange
            // UIKit selects the character before a caret, then deletes the
            // selection: that is the caret's Backspace, which the editor's own
            // rules decide (an atom or a fold selects first). A character a
            // person selected is deleted as selected.
            let grown = before.flatMap { $0 == uikitSelection ? $0 : nil }
            uikitSelection = nil
            if let grown, grown.hi - grown.lo == 1, !composing, !chromeFocused {
                set_selected(wsHandle, cRange(grown.hi, grown.hi), false)
            }
            backspace(wsHandle)
            if chromeFocused {
                chromeMarkedLength = 0
                mtkView.requestFrame()
                return
            }
            rememberStaleCaret(before)
            layoutNow()
            // Deleting a range leaves UIKit's selection display at its old end.
            inputDelegate?.selectionDidChange(nil)
        }

        // MARK: - Dictation

        /// Dictation's final phrases, inserted as one text. UIKit re-reads
        /// the selection after a keyboard insert but not after this one, so
        /// it is told; dictation is over, so no composition state is at stake.
        func insertDictationResult(_ dictationResult: [UIDictationPhrase]) {
            let text = dictationResult.map(\.text).joined()
            insertText(text)
            inputDelegate?.selectionWillChange(self)
            inputDelegate?.selectionDidChange(self)
        }

        /// Text with alternatives (dictation, some keyboards): the text is
        /// what counts; alternatives are not kept.
        func insertText(_ text: String, alternatives _: [String], style _: UITextAlternativeStyle) {
            insertText(text)
        }

        // MARK: - UITextInput: text

        func text(in range: UITextRange) -> String? {
            guard let wsHandle, let range = range as? TextRange else { return nil }
            guard let result = text_in_range(wsHandle, cRange(range.lo, range.hi)) else { return nil }
            let text = String(cString: result)
            free_text(result)
            return text
        }

        func replace(_ range: UITextRange, withText text: String) {
            commitPendingSelection()
            guard let wsHandle, let range = range as? TextRange else { return }
            marked = nil
            text.withCString { replace_text(wsHandle, cRange(range.lo, range.hi), $0) }
            layoutNow()
        }

        /// UIKit's writes during a loupe or handle drag, held until it ends:
        /// the note neither reveals nor reflows under a moving caret.
        private var pendingSelection: TextRange?

        var selectedTextRange: UITextRange? {
            get {
                if let floating { return floating.target }
                if let pendingSelection { return pendingSelection }
                guard let wsHandle else { return nil }
                let range = get_selected(wsHandle)
                if range.none { return nil }
                return TextRange(Int(range.start.pos), Int(range.end.pos))
            }
            set {
                guard let wsHandle, let range = newValue as? TextRange else { return }
                if let floating {
                    floating.target = range
                    placeFloatingTarget()
                    return
                }
                let dragging = page?.textDragMoving ?? false
                if dragging {
                    // Held until the lift, whether UIKit's write or the
                    // crawl's: the note neither reveals nor reflows under
                    // the moving end.
                    pendingSelection = range
                    mtkView.requestFrame()
                    return
                }
                // A write outside a drag stands on its own; a held one is
                // superseded, as the lift's write supersedes the crawl's.
                pendingSelection = nil
                if textInteractionActive {
                    // A tap's write applies now, and the keyboard hears of it
                    // now: its spelling bubble and UIKit's double-tap menu are
                    // decided while the tap is still in hand.
                    inputDelegate?.selectionWillChange(self)
                    set_selected(wsHandle, cRange(range.lo, range.hi), false)
                    inputDelegate?.selectionDidChange(self)
                    mtkView.requestFrame()
                    return
                }
                // A handle drag writes at lift, with the moved end under the
                // finger: no reveal, which would scroll to the far end.
                let reveal = !(page?.textDragActive ?? false)
                set_selected(wsHandle, cRange(range.lo, range.hi), reveal)
                uikitSelection = reveal ? range : nil
                mtkView.requestFrame()
            }
        }

        /// UIKit's drag of a handle or the loupe asks for the position under
        /// its own handle or loupe caret as the finger moves. A handle's
        /// candidate range stays UIKit's until the lift; the loupe's caret is
        /// written as it goes. Either way the point it asked about last is
        /// where the moving end sits, and a crawl re-asks that point.
        private var lastProbe: (offset: Int, point: CGPoint)?
        /// The end that stays put while a crawl moves the other; nil for a
        /// caret. Fixed when the crawl starts, so crossing it keeps the pair.
        private var crawlAnchor: Int??
        private var followingCrawl = false
        func dragBegan() {
            lastProbe = nil
            crawlAnchor = nil
        }

        /// UIKit's loupe magnifies the handle, not the page moving under it:
        /// while a crawl scrolls the page, the loupe is hidden. It has no
        /// API; it is the loupe-named view in the scene's windows.
        func hideLoupe() {
            func walk(_ v: UIView, _ depth: Int) {
                if depth > 8 { return }
                if String(describing: type(of: v)).lowercased().contains("loupe") {
                    v.isHidden = true
                    v.alpha = 0
                    return
                }
                for c in v.subviews { walk(c, depth + 1) }
            }
            for w in window?.windowScene?.windows ?? [] { walk(w, 0) }
        }

        /// A crawl scrolled the page under a still finger, so UIKit asked for
        /// nothing: the moving end goes to the text now beneath the point
        /// UIKit last asked about, as UIKit's next move would put it.
        func followCrawl() {
            hideLoupe()
            DispatchQueue.main.async { [weak self] in self?.hideLoupe() }
            guard floating == nil, let probe = lastProbe, let range = selectedTextRange as? TextRange
            else { return }
            if crawlAnchor == nil {
                crawlAnchor = .some(range.isEmpty ? nil
                    : (abs(probe.offset - range.hi) <= abs(probe.offset - range.lo) ? range.lo : range.hi))
            }
            followingCrawl = true
            defer { followingCrawl = false }
            guard let under = closestPosition(to: probe.point) as? TextPosition, let anchor = crawlAnchor else { return }
            let next = anchor.map { TextRange(min($0, under.offset), max($0, under.offset)) }
                ?? TextRange(under.offset, under.offset)
            if next != range {
                selectedTextRange = next
                uikitSelection = nil
                // UIKit draws its highlight from its own candidate range,
                // which follows a change it hears of; the bare notification
                // leaves the keyboard's context alone.
                inputDelegate?.selectionDidChange(self)
                if let display = selectionDisplay {
                    display.setNeedsSelectionUpdate()
                    display.layoutManagedSubviews()
                }
            }
        }

        /// The editor takes the range UIKit last wrote. The moved end is
        /// under the finger that placed it, so no reveal scroll. The keyboard
        /// is told: it computed its context (capitalization, suggestions) at
        /// the old selection and only recomputes on this pair.
        private func commitPendingSelection() {
            guard let range = pendingSelection, let wsHandle else { return }
            pendingSelection = nil
            // The page is gone: the write was for a note no longer here.
            guard page != nil else { return }
            inputDelegate?.selectionWillChange(self)
            set_selected(wsHandle, cRange(range.lo, range.hi), false)
            inputDelegate?.selectionDidChange(self)
            mtkView.requestFrame()
        }

        // MARK: - Spacebar cursor

        /// The blue cursor follows the finger; a grey caret shows where it
        /// lands. The selection commits on lift, so the note does not reveal
        /// and reflow under the moving cursor.
        private final class FloatingCursor {
            var target: TextRange?
            let finger: UIView
            let landing: UIView
            /// The finger's travel is windowed like a mouse's: a push past
            /// an edge slides the window, so coming back moves the cursor at
            /// once. Points from UIKit map into the view by this origin.
            var window: CGRect

            init(finger: UIView, landing: UIView, window: CGRect) {
                self.finger = finger
                self.landing = landing
                self.window = window
            }

            func slide(to point: CGPoint) -> CGPoint {
                if point.x < window.minX { window.origin.x = point.x }
                if point.x > window.maxX { window.origin.x = point.x - window.width }
                if point.y < window.minY { window.origin.y = point.y }
                if point.y > window.maxY { window.origin.y = point.y - window.height }
                return CGPoint(x: point.x - window.minX, y: point.y - window.minY)
            }
        }

        private var floating: FloatingCursor?

        func beginFloatingCursor(at point: CGPoint) {
            guard floating == nil, point.x.isFinite, point.y.isFinite else { return }
            let target = selectedTextRange as? TextRange
            let finger = cursorView(tintColor)
            let landing = cursorView(.systemGray)
            for view in [landing, finger] {
                view.isUserInteractionEnabled = false
                addSubview(view)
            }
            let cursor = FloatingCursor(finger: finger, landing: landing, window: bounds)
            cursor.target = target
            floating = cursor
            selectionDisplay?.cursorView.isHidden = true
            placeFloatingTarget()
            if target?.isEmpty == true, landing.frame.intersects(bounds) {
                cursor.window.origin = CGPoint(x: point.x - landing.center.x, y: point.y - landing.center.y)
            }
            updateFloatingCursor(at: point)
        }

        func updateFloatingCursor(at point: CGPoint) {
            guard let floating else { return }
            guard point.x.isFinite, point.y.isFinite, floating.landing.bounds.size.height.isFinite else {
                return
            }
            let local = floating.slide(to: point)
            if let page {
                page.crawl.update(convert(local, to: page))
            }
            let size = floating.landing.bounds.size
            let x = min(max(local.x, 0), bounds.width)
            let y = min(max(local.y, size.height / 2), bounds.height - size.height / 2)
            floating.finger.bounds.size = size
            floating.finger.center = CGPoint(x: x, y: y)
        }

        func endFloatingCursor() {
            page?.crawl.stop()
            guard let cursor = floating else { return }
            floating = nil
            cursor.finger.removeFromSuperview()
            cursor.landing.removeFromSuperview()
            selectionDisplay?.cursorView.isHidden = false
            // The keyboard recomputes its suggestions on this pair, as after
            // a tap.
            if let target = cursor.target, let wsHandle, !chromeFocused {
                inputDelegate?.selectionWillChange(self)
                set_selected(wsHandle, cRange(target.lo, target.hi), false)
                inputDelegate?.selectionDidChange(self)
                mtkView.requestFrame()
            }
        }

        private func cursorView(_ color: UIColor) -> UIView {
            let view = UIStandardTextCursorView()
            view.tintColor = color
            view.isBlinking = false
            return view
        }

        private func placeFloatingTarget() {
            guard let floating, let target = floating.target else { return }
            let rect = caretRect(for: target.end)
            guard !rect.isNull else { return }
            floating.landing.frame = rect
            if floating.finger.bounds.size == .zero {
                floating.finger.bounds.size = rect.size
            }
        }

        // MARK: - Edit menu actions

        override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
            let selection = selectedTextRange
            switch action {
            case #selector(copy(_:)):
                return selection?.isEmpty == false
            case #selector(cut(_:)):
                return documentEditable && selection?.isEmpty == false
            case #selector(paste(_:)):
                return documentEditable
                    && (UIPasteboard.general.hasStrings || UIPasteboard.general.hasImages
                        || UIPasteboard.general.hasURLs)
            case #selector(select(_:)):
                return selection?.isEmpty == true && hasText
            case #selector(selectAll(_:)):
                return hasText
            case NSSelectorFromString("replace:"):
                return documentEditable
            case #selector(replace(_:withText:)):
                return false
            default:
                return super.canPerformAction(action, withSender: sender)
            }
        }

        override func copy(_: Any?) {
            menuVisible = false
            guard let range = selectedTextRange, let text = text(in: range), !text.isEmpty else { return }
            UIPasteboard.general.string = text
        }

        override func cut(_ sender: Any?) {
            menuVisible = false
            commitPendingSelection()
            guard let range = selectedTextRange, !range.isEmpty else { return }
            copy(sender)
            inputDelegate?.selectionWillChange(self)
            replace(range, withText: "")
            inputDelegate?.selectionDidChange(self)
        }

        /// The editor's paste: a URL over a selection becomes a link. Text
        /// applies now, like any UIKit edit; an image arrives next frame.
        override func paste(_: Any?) {
            menuVisible = false
            commitPendingSelection()
            guard let wsHandle else { return }
            // a spreadsheet copies cells as text and as a picture of them: the
            // text is the paste. A line beside an image names the image.
            let text = UIPasteboard.general.string ?? UIPasteboard.general.url?.absoluteString
            let cells = text.map { $0.contains("\t") || $0.contains("\n") } ?? false
            if let gif = UIPasteboard.general.data(forPasteboardType: UTType.gif.identifier), !cells {
                mtkView.importContent(.imageData(gif), isPaste: true)
                mtkView.requestFrame()
            } else if let image = UIPasteboard.general.image, !cells {
                mtkView.importContent(.image(image), isPaste: true)
                mtkView.requestFrame()
            } else if let text {
                inputDelegate?.selectionWillChange(self)
                text.withCString { paste_text(wsHandle, $0) }
                layoutNow()
                inputDelegate?.selectionDidChange(self)
            }
        }

        /// The spelling bubble's pick, and the autocorrect revert. UIKit sends
        /// its private replacement object; its range and text are read by key.
        /// Unlike the keyboard's own replacements, this one leaves UIKit's
        /// selection where it was, so the edit is reported like the editor's.
        @objc func replace(_ sender: Any?) {
            guard documentEditable, let replacement = sender as? NSObject,
                  let range = replacement.value(forKey: "range") as? UITextRange,
                  let text = replacement.value(forKey: "replacementText") as? String
            else { return }
            replaceReported(range, withText: text)
        }

        /// A replacement made for UIKit rather than by it.
        private func replaceReported(_ range: UITextRange, withText text: String) {
            inputDelegate?.selectionWillChange(self)
            inputDelegate?.textWillChange(self)
            replace(range, withText: text)
            inputDelegate?.textDidChange(self)
            inputDelegate?.selectionDidChange(self)
        }

        override func select(_: Any?) {
            menuVisible = false
            guard !chromeFocused, let caret = selectedTextRange?.start,
                  let word = tokenizer.rangeEnclosingPosition(caret, with: .word, inDirection: .storage(.backward))
                  ?? tokenizer.rangeEnclosingPosition(caret, with: .word, inDirection: .storage(.forward))
            else { return }
            inputDelegate?.selectionWillChange(self)
            selectedTextRange = word
            uikitSelection = nil
            inputDelegate?.selectionDidChange(self)
        }

        override func selectAll(_: Any?) {
            menuVisible = false
            guard !chromeFocused else { return }
            inputDelegate?.selectionWillChange(self)
            selectedTextRange = TextRange(0, endOffset)
            uikitSelection = nil
            inputDelegate?.selectionDidChange(self)
        }

        // MARK: - UITextInput: marked text

        var markedTextRange: UITextRange? {
            marked.map { TextRange($0.lo, $0.hi) }
        }

        func setMarkedText(_ markedText: String?, selectedRange: NSRange) {
            commitPendingSelection()
            guard let wsHandle else { return }
            let text = markedText ?? ""
            if chromeFocused {
                for _ in 0..<chromeMarkedLength {
                    backspace(wsHandle)
                }
                text.withCString { insert_text(wsHandle, $0) }
                chromeMarkedLength = text.count
                mtkView.requestFrame()
                return
            }
            let target = marked ?? currentRange()
            text.withCString { replace_text(wsHandle, cRange(target.lo, target.hi), $0) }
            let length = text.utf16.count
            marked = length > 0 ? (target.lo, target.lo + length) : nil

            let lo = target.lo + selectedRange.location
            let hi = lo + selectedRange.length
            inputDelegate?.selectionWillChange(self)
            set_selected(wsHandle, cRange(lo, hi), true)
            inputDelegate?.selectionDidChange(self)
            layoutNow()
        }

        func unmarkText() {
            if chromeFocused {
                chromeMarkedLength = 0
                return
            }
            guard marked != nil else { return }
            inputDelegate?.selectionWillChange(self)
            marked = nil
            inputDelegate?.selectionDidChange(self)
        }

        private func currentRange() -> (lo: Int, hi: Int) {
            guard let range = selectedTextRange as? TextRange else { return (0, 0) }
            return (range.lo, range.hi)
        }

        // MARK: - UITextInput: positions

        var beginningOfDocument: UITextPosition { TextPosition(0) }

        var endOfDocument: UITextPosition {
            guard let wsHandle else { return TextPosition(0) }
            return TextPosition(Int(end_of_document(wsHandle).pos))
        }

        private var endOffset: Int {
            (endOfDocument as? TextPosition)?.offset ?? 0
        }

        func textRange(from fromPosition: UITextPosition, to toPosition: UITextPosition) -> UITextRange? {
            guard let from = fromPosition as? TextPosition, let to = toPosition as? TextPosition else {
                return nil
            }
            return TextRange(min(from.offset, to.offset), max(from.offset, to.offset))
        }

        func position(from position: UITextPosition, offset: Int) -> UITextPosition? {
            guard let position = position as? TextPosition else { return nil }
            let result = position.offset + offset
            guard result >= 0, result <= endOffset else { return nil }
            return TextPosition(result)
        }

        func position(
            from position: UITextPosition, in direction: UITextLayoutDirection, offset: Int
        ) -> UITextPosition? {
            guard let wsHandle, let position = position as? TextPosition else { return nil }
            let result = position_offset_in_direction(
                wsHandle, cPosition(position.offset),
                CTextLayoutDirection(rawValue: UInt32(direction.rawValue)), Int32(offset)
            )
            return result.none ? nil : TextPosition(Int(result.pos))
        }

        func compare(_ position: UITextPosition, to other: UITextPosition) -> ComparisonResult {
            let a = (position as? TextPosition)?.offset ?? 0
            let b = (other as? TextPosition)?.offset ?? 0
            return a < b ? .orderedAscending : a > b ? .orderedDescending : .orderedSame
        }

        func offset(from: UITextPosition, to toPosition: UITextPosition) -> Int {
            let a = (from as? TextPosition)?.offset ?? 0
            let b = (toPosition as? TextPosition)?.offset ?? 0
            return b - a
        }

        func position(within range: UITextRange, farthestIn direction: UITextLayoutDirection) -> UITextPosition? {
            return switch direction {
            case .left, .up: range.start
            case .right, .down: range.end
            @unknown default: nil
            }
        }

        func characterRange(
            byExtending position: UITextPosition, in direction: UITextLayoutDirection
        ) -> UITextRange? {
            guard let next = self.position(from: position, in: direction, offset: 1) else { return nil }
            return textRange(from: position, to: next)
        }

        func baseWritingDirection(
            for _: UITextPosition, in _: UITextStorageDirection
        ) -> NSWritingDirection {
            .leftToRight
        }

        func setBaseWritingDirection(_: NSWritingDirection, for _: UITextRange) {}

        // MARK: - UITextInput: geometry

        func firstRect(for range: UITextRange) -> CGRect {
            guard let wsHandle, let range = range as? TextRange else { return lastCaretRect }
            return localRect(first_rect(wsHandle, cRange(range.lo, range.hi))) ?? caretRect(for: range.start)
        }

        /// Never null: UIKit animates its caret from the last rect, and a
        /// null one puts NaN in that animation. A position with no geometry
        /// (off screen, mid-layout) answers with the last caret rect.
        func caretRect(for position: UITextPosition) -> CGRect {
            if let offset = (position as? TextPosition)?.offset, !staleCarets.isEmpty {
                let now = (selectedTextRange as? TextRange)?.lo
                if staleCarets.contains(offset), let now, var rect = realCaretRect(now) {
                    rect.size.width = 2
                    return rect
                }
                // UIKit has moved on to the caret the edit left.
                if offset == now {
                    staleCarets = []
                }
            }
            guard let position = position as? TextPosition, var rect = realCaretRect(position.offset) else {
                return lastCaretRect
            }
            rect.size.width = 2
            lastCaretRect = rect
            return rect
        }

        private var lastCaretRect = CGRect(x: 0, y: 0, width: 2, height: 22)

        /// The caret's rect at an offset, or nil where nothing is laid out.
        private func realCaretRect(_ offset: Int) -> CGRect? {
            guard let wsHandle else { return nil }
            return localRect(cursor_rect_at_position(wsHandle, cPosition(offset)))
        }

        func selectionRects(for range: UITextRange) -> [UITextSelectionRect] {
            guard let wsHandle, let range = range as? TextRange, !range.isEmpty else { return [] }
            let rects = selection_rects(wsHandle, cRange(range.lo, range.hi))
            defer { free_selection_rects(rects) }
            let count = Int(rects.size)
            let out = (0..<count).compactMap { i in
                localRect(rects.rects[i]).map {
                    TextSelectionRect($0, containsStart: i == 0, containsEnd: i == count - 1)
                }
            }
            return out
        }

        func closestPosition(to point: CGPoint) -> UITextPosition? {
            guard let wsHandle else { return nil }
            let point = floating.map { CGPoint(x: point.x - $0.window.minX, y: point.y - $0.window.minY) } ?? point
            let p = convert(point, to: mtkView)
            let result = position_at_point(wsHandle, CPoint(x: p.x, y: p.y))
            if !result.none, !followingCrawl, page?.textDragMoving == true {
                lastProbe = (Int(result.pos), point)
            }
            return result.none ? nil : TextPosition(Int(result.pos))
        }

        func closestPosition(to point: CGPoint, within range: UITextRange) -> UITextPosition? {
            guard let range = range as? TextRange,
                  let position = closestPosition(to: point) as? TextPosition
            else { return nil }
            return TextPosition(min(max(position.offset, range.lo), range.hi))
        }

        func characterRange(at point: CGPoint) -> UITextRange? {
            guard let position = closestPosition(to: point) as? TextPosition else { return nil }
            let end = endOffset
            if position.offset < end {
                return TextRange(position.offset, position.offset + 1)
            } else if end > 0 {
                return TextRange(end - 1, end)
            }
            return nil
        }

        /// Editor rect (Metal view points) in this view's space; nil when the
        /// editor has no geometry for it (e.g. off screen).
        private func localRect(_ r: CRect) -> CGRect? {
            if r.min_x == 0, r.min_y == 0, r.max_x == 0, r.max_y == 0 { return nil }
            guard [r.min_x, r.min_y, r.max_x, r.max_y].allSatisfy(\.isFinite) else {
                return nil
            }
            let rect = CGRect(x: r.min_x, y: r.min_y, width: r.max_x - r.min_x, height: r.max_y - r.min_y)
            return convert(rect, from: mtkView)
        }

        // MARK: - Gesture relationships

        override func gestureRecognizerShouldBegin(_ gestureRecognizer: UIGestureRecognizer) -> Bool {
            if blocksNavigationPop(gestureRecognizer) {
                return false
            }
            return super.gestureRecognizerShouldBegin(gestureRecognizer)
        }
    }

    extension TextInputView: UIGestureRecognizerDelegate {
        /// The list-item or image hold runs beside the page pan (the editor ignores the
        /// pan while an item is lifted) and the touch watch.
        func gestureRecognizer(
            _ gestureRecognizer: UIGestureRecognizer,
            shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
        ) -> Bool {
            if gestureRecognizer === page?.touches || otherGestureRecognizer === page?.touches {
                return true
            }
            if gestureRecognizer === reorderPress {
                return otherGestureRecognizer === page?.scrollPan
            }
            return false
        }
    }

    extension TextInputView: UITextInteractionDelegate {
        func interactionShouldBegin(_ interaction: UITextInteraction, at point: CGPoint) -> Bool {
            return true
        }

        func interactionWillBegin(_: UITextInteraction) {
            textInteractionActive = true
        }

        func interactionDidEnd(_: UITextInteraction) {
            textInteractionActive = false
            commitPendingSelection()
        }
    }

    // MARK: - Menus

    extension TextInputView: UIEditMenuInteractionDelegate {
        /// The text interaction's own menu: link actions join the standard ones.
        func editMenu(for _: UITextRange, suggestedActions: [UIMenuElement]) -> UIMenu? {
            uikitMenuAsked = true
            menuVisible = true
            return UIMenu(children: editorMenuItems(atom: false) + standardMenuItems(suggestedActions))
        }

        /// The menu for a tapped link or image.
        func editMenuInteraction(
            _: UIEditMenuInteraction, menuFor _: UIEditMenuConfiguration,
            suggestedActions: [UIMenuElement]
        ) -> UIMenu? {
            UIMenu(children: editorMenuItems(atom: menuForAtom) + standardMenuItems(suggestedActions))
        }

        /// Clear of the selection, so the menu does not cover what it acts on.
        func editMenuInteraction(
            _: UIEditMenuInteraction, targetRectFor _: UIEditMenuConfiguration
        ) -> CGRect {
            guard let range = selectedTextRange as? TextRange else { return .null }
            if range.isEmpty {
                return realCaretRect(range.lo) ?? .null
            }
            return selectionRects(for: range).reduce(CGRect.null) { $0.union($1.rect) }
        }

        func editMenuInteraction(
            _: UIEditMenuInteraction, willPresentMenuFor _: UIEditMenuConfiguration,
            animator _: UIEditMenuInteractionAnimating
        ) {
            menuVisible = true
        }

        func editMenuInteraction(
            _: UIEditMenuInteraction, willDismissMenuFor _: UIEditMenuConfiguration,
            animator _: UIEditMenuInteractionAnimating
        ) {
            menuVisible = false
        }

        /// Open for a diagram; Open and Copy for a selected link; Edit for an
        /// atom (image, diagram, preview), which has no source on screen to
        /// select; Copy Image for a picture; Refresh for a link preview.
        private func editorMenuItems(atom: Bool) -> [UIMenuElement] {
            guard let wsHandle else { return [] }
            var items: [UIMenuElement] = spellingMenuItems()
            if atom, selection_has_diagram(wsHandle) {
                items.append(UIAction(title: "Open", image: UIImage(systemName: "arrow.up.left.and.arrow.down.right")) { [weak self] _ in
                    open_selected_diagram(wsHandle)
                    self?.mtkView.requestFrame()
                })
            }
            if atom {
                items.append(UIAction(title: "Edit", image: UIImage(systemName: "pencil")) { [weak self] _ in
                    enter_selected_atom(wsHandle)
                    self?.becomeFirstResponder()
                    self?.mtkView.requestFrame()
                })
            }
            if atom, selection_has_picture(wsHandle) {
                items.append(UIAction(title: "Copy Image", image: UIImage(systemName: "photo")) { [weak self] _ in
                    copy_image(wsHandle)
                    self?.mtkView.requestFrame()
                })
            }
            let target = selection_open_target(wsHandle)
            if let target {
                let url = String(cString: target)
                free_text(target)
                let open = selection_target_is_image(wsHandle) ? "Open Image" : "Open Link"
                items.append(UIAction(title: open, image: UIImage(systemName: "arrow.up.forward.app")) { [weak self] _ in
                    open_selection_links(wsHandle)
                    self?.mtkView.requestFrame()
                })
                items.append(UIAction(title: "Copy Link", image: UIImage(systemName: "link")) { _ in
                    UIPasteboard.general.string = url
                })
            }
            if let link = selection_heading_link(wsHandle) {
                let url = String(cString: link)
                free_text(link)
                items.append(UIAction(title: "Copy Heading Link", image: UIImage(systemName: "link")) { _ in
                    UIPasteboard.general.string = url
                })
            }
            if atom, target != nil {
                items.append(UIAction(title: "Refresh Preview", image: UIImage(systemName: "arrow.clockwise")) { [weak self] _ in
                    refresh_selection_previews(wsHandle)
                    self?.mtkView.requestFrame()
                })
            }
            return items
        }

        /// Unlearn for a word the person taught the system, when the caret is in one.
        private func unlearnMenuItems(_ wsHandle: UnsafeMutableRawPointer) -> [UIMenuElement] {
            guard let caret = selectedTextRange?.start,
                  let range = tokenizer.rangeEnclosingPosition(caret, with: .word, inDirection: .storage(.backward))
                  ?? tokenizer.rangeEnclosingPosition(caret, with: .word, inDirection: .storage(.forward)),
                  let word = text(in: range), UITextChecker.hasLearnedWord(word)
            else { return [] }
            let language = Spelling.language(textInputMode)
            return [UIAction(title: "Unlearn Spelling", image: UIImage(systemName: "arrow.uturn.backward")) { [weak self] _ in
                UITextChecker.unlearnWord(word)
                spelling_answer(wsHandle, word, !Spelling.isMisspelled(word, language: language))
                self?.mtkView.requestFrame()
            }]
        }

        /// Fixes for the misspelled word the selection is in.
        private func spellingMenuItems() -> [UIMenuElement] {
            guard documentEditable, let wsHandle,
                  UserDefaults.standard.object(forKey: "spellCheck") as? Bool ?? true
            else { return [] }
            let misspelling = selection_misspelling(wsHandle)
            if misspelling.none { return unlearnMenuItems(wsHandle) }
            let range = TextRange(Int(misspelling.start.pos), Int(misspelling.end.pos))
            guard let word = text(in: range) else { return [] }
            let language = Spelling.language(textInputMode)
            var items: [UIMenuElement] = Spelling.guesses(word, language: language).map { guess in
                UIAction(title: guess) { [weak self] _ in
                    // the word may have moved while the menu was open
                    guard let self, self.text(in: range) == word else { return }
                    self.replaceReported(range, withText: guess)
                }
            }
            items.append(UIAction(title: "Learn Spelling", image: UIImage(systemName: "checkmark")) { [weak self] _ in
                UITextChecker.learnWord(word)
                spelling_answer(wsHandle, word, true)
                self?.mtkView.requestFrame()
            })
            items.append(UIAction(title: "Ignore Spelling", image: UIImage(systemName: "eye.slash")) { [weak self] _ in
                spelling_ignore(wsHandle, word)
                self?.mtkView.requestFrame()
            })
            return items
        }

        /// The system's Cut / Copy / Paste group, with "Copy Rendered" right
        /// after it while there is a selection.
        private func standardMenuItems(_ suggested: [UIMenuElement]) -> [UIMenuElement] {
            let standard = suggested.withoutUndo
            guard let wsHandle, let range = selectedTextRange, !range.isEmpty else { return standard }
            let copyRendered = UIAction(title: "Copy Rendered", image: UIImage(systemName: "textformat")) { [weak self] _ in
                copy_rendered(wsHandle)
                self?.mtkView.requestFrame()
            }
            let group = standard.firstIndex { $0.contains(action: NSSelectorFromString("copy:")) }
            var items = standard
            items.insert(copyRendered, at: group.map { $0 + 1 } ?? items.count)
            return items
        }
    }

    extension UIMenuElement {
        /// Whether this is the command with `action` or a menu containing it.
        func contains(action: Selector) -> Bool {
            if let command = self as? UICommand { return command.action == action }
            if let menu = self as? UIMenu { return menu.children.contains { $0.contains(action: action) } }
            return false
        }
    }

    extension [UIMenuElement] {
        /// Undo lives on shake and command-Z, not the selection menu.
        var withoutUndo: [UIMenuElement] {
            compactMap { element in
                if let command = element as? UICommand,
                   command.action == NSSelectorFromString("undo:")
                   || command.action == NSSelectorFromString("redo:")
                {
                    return nil
                }
                if let menu = element as? UIMenu {
                    return menu.replacingChildren(menu.children.withoutUndo)
                }
                return element
            }
        }
    }

    // MARK: - Drop

    extension TextInputView: UIDropInteractionDelegate {
        func dropInteraction(_: UIDropInteraction, canHandle session: UIDropSession) -> Bool {
            session.items.count == 1 && session.hasItemsConforming(toTypeIdentifiers: [
                UTType.image.identifier, UTType.fileURL.identifier, UTType.text.identifier,
            ])
        }

        func dropInteraction(_: UIDropInteraction, sessionDidUpdate _: UIDropSession) -> UIDropProposal {
            UIDropProposal(operation: .copy)
        }

        /// Through the editor's import, like paste; the frame that applies it
        /// reports the change to UIKit.
        func dropInteraction(_: UIDropInteraction, performDrop session: UIDropSession) {
            let mtkView = mtkView
            if session.hasItemsConforming(toTypeIdentifiers: [UTType.gif.identifier]) {
                for item in session.items {
                    _ = item.itemProvider.loadDataRepresentation(forTypeIdentifier: UTType.gif.identifier) { gif, _ in
                        guard let gif else { return }
                        DispatchQueue.main.async {
                            mtkView.importContent(.imageData(gif), isPaste: true)
                            mtkView.requestFrame()
                        }
                    }
                }
            } else if session.hasItemsConforming(toTypeIdentifiers: [UTType.image.identifier]) {
                _ = session.loadObjects(ofClass: UIImage.self) { images in
                    for case let image as UIImage in images {
                        mtkView.importContent(.image(image), isPaste: true)
                    }
                    mtkView.requestFrame()
                }
            } else if session.hasItemsConforming(toTypeIdentifiers: [UTType.fileURL.identifier]) {
                _ = session.loadObjects(ofClass: URL.self) { urls in
                    for url in urls {
                        mtkView.importContent(.url(url), isPaste: true)
                    }
                    mtkView.requestFrame()
                }
            } else {
                _ = session.loadObjects(ofClass: String.self) { strings in
                    for string in strings {
                        mtkView.importContent(.text(string), isPaste: true)
                    }
                    mtkView.requestFrame()
                }
            }
        }
    }

    // MARK: - Undo

    /// The editor's history, for shake-to-undo and command-Z.
    final class EditorUndoManager: UndoManager {
        weak var view: TextInputView?

        override var canUndo: Bool { view?.wsHandle.map { can_undo($0) } ?? false }
        override var canRedo: Bool { view?.wsHandle.map { can_redo($0) } ?? false }

        override func undo() {
            view?.applyHistory(redo: false)
        }

        override func redo() {
            view?.applyHistory(redo: true)
        }
    }

    // MARK: - Recognizers

    /// Recognizes at touch-down when that touch stopped a coasting page, so
    /// the stop places no caret. Fails at once otherwise, so nothing waits.
    final class CoastStopRecognizer: UIGestureRecognizer {
        var stopCoast: () -> Bool = { false }

        override init(target: Any?, action: Selector?) {
            super.init(target: target, action: action)
            delaysTouchesBegan = false
            delaysTouchesEnded = false
            cancelsTouchesInView = false
        }

        convenience init() {
            self.init(target: nil, action: nil)
        }

        override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
            guard state == .possible else { return }
            state = stopCoast() ? .recognized : .failed
        }
    }

    /// A stationary hold on a list item lifts it for reordering. Decides at
    /// touch-down whether it can begin at all, fails on movement before the
    /// hold, and then drives the drag until the finger lifts.
    final class ReorderPressRecognizer: UIGestureRecognizer {
        var canStart: (CGPoint) -> Bool = { _ in false }
        var start: (CGPoint) -> Bool = { _ in false }
        var move: (CGPoint) -> Void = { _ in }
        var end: (CGPoint, Bool) -> Void = { _, _ in }
        /// The view its points are measured in, its own when unset.
        weak var space: UIView?

        private var origin: CGPoint?
        private var hold: DispatchWorkItem?

        override init(target: Any?, action: Selector?) {
            super.init(target: target, action: action)
            delaysTouchesBegan = false
            delaysTouchesEnded = false
        }

        convenience init() {
            self.init(target: nil, action: nil)
        }

        override func touchesBegan(_ touches: Set<UITouch>, with _: UIEvent) {
            guard state == .possible, origin == nil, touches.count == 1, let touch = touches.first else {
                state = .failed
                return
            }
            let point = touch.location(in: space ?? view)
            guard canStart(point) else {
                state = .failed
                return
            }
            origin = point
            let task = DispatchWorkItem { [weak self] in self?.lift() }
            hold = task
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.4, execute: task)
        }

        private func lift() {
            guard state == .possible, let origin else { return }
            state = start(origin) ? .began : .failed
        }

        override func touchesMoved(_ touches: Set<UITouch>, with _: UIEvent) {
            guard let origin, let touch = touches.first else { return }
            let point = touch.location(in: space ?? view)
            switch state {
            case .possible:
                if hypot(point.x - origin.x, point.y - origin.y) > 12 {
                    hold?.cancel()
                    state = .failed
                }
            case .began, .changed:
                state = .changed
                move(point)
            default:
                break
            }
        }

        override func touchesEnded(_ touches: Set<UITouch>, with _: UIEvent) {
            finish(touches, cancelled: false)
        }

        override func touchesCancelled(_ touches: Set<UITouch>, with _: UIEvent) {
            finish(touches, cancelled: true)
        }

        private func finish(_ touches: Set<UITouch>, cancelled: Bool) {
            hold?.cancel()
            if state == .began || state == .changed {
                let point = touches.first?.location(in: space ?? view) ?? origin ?? .zero
                end(point, cancelled)
                state = cancelled ? .cancelled : .ended
            } else {
                state = .failed
            }
        }

        override func reset() {
            hold?.cancel()
            hold = nil
            origin = nil
        }
    }

    extension UIGestureRecognizer {
        /// UIKit's selection-handle drag. Named in Runestone the same way.
        var isRangeAdjustment: Bool {
            (name ?? "").contains("RangeAdjustment")
                || NSStringFromClass(type(of: self)).contains("RangeAdjustment")
        }

        /// UIKit's caret drag under the loupe.
        var isCaretDrag: Bool {
            (name ?? "").contains("InteractiveRefinement")
                || NSStringFromClass(type(of: self)).contains("Loupe")
        }

        /// UIKit's tap-then-drag selection.
        var isSelectionDrag: Bool {
            (name ?? "").contains("TapAndAHalf")
        }
    }

    // MARK: - Tokenizer

    /// The editor's text units, read in place, for every granularity: Apple's
    /// word, sentence, and paragraph rules, and lines as the editor's wrap
    /// rows, each ending before its newline.
    final class EditorTokenizer: NSObject, UITextInputTokenizer {
        private weak var view: TextInputView?

        init(textInput: TextInputView) {
            view = textInput
        }

        func rangeEnclosingPosition(
            _ position: UITextPosition, with granularity: UITextGranularity,
            inDirection direction: UITextDirection
        ) -> UITextRange? {
            guard let wsHandle = view?.wsHandle, let p = position as? TextPosition else { return nil }
            let r = unit_enclosing(wsHandle, cPosition(p.offset), granularity.c, direction.isBackward)
            return r.none ? nil : TextRange(Int(r.start.pos), Int(r.end.pos))
        }

        func position(
            from position: UITextPosition, toBoundary granularity: UITextGranularity,
            inDirection direction: UITextDirection
        ) -> UITextPosition? {
            guard let wsHandle = view?.wsHandle, let p = position as? TextPosition else { return nil }
            let r = unit_boundary_from(wsHandle, cPosition(p.offset), granularity.c, direction.isBackward)
            return r.none ? nil : TextPosition(Int(r.pos))
        }

        func isPosition(
            _ position: UITextPosition, atBoundary granularity: UITextGranularity,
            inDirection direction: UITextDirection
        ) -> Bool {
            guard let wsHandle = view?.wsHandle, let p = position as? TextPosition else { return false }
            return unit_at_boundary(wsHandle, cPosition(p.offset), granularity.c, direction.isBackward)
        }

        func isPosition(
            _ position: UITextPosition, withinTextUnit granularity: UITextGranularity,
            inDirection direction: UITextDirection
        ) -> Bool {
            guard let wsHandle = view?.wsHandle, let p = position as? TextPosition else { return false }
            return unit_within(wsHandle, cPosition(p.offset), granularity.c, direction.isBackward)
        }
    }

    extension UITextGranularity {
        var c: CTextGranularity { CTextGranularity(rawValue: UInt32(rawValue)) }
    }

    extension UITextDirection {
        /// Storage backward, or layout left or up.
        var isBackward: Bool {
            self == .storage(.backward) || self == .layout(.left) || self == .layout(.up)
        }
    }

    // MARK: - Positions

    final class TextPosition: UITextPosition {
        let offset: Int

        init(_ offset: Int) {
            self.offset = offset
        }

        override func isEqual(_ object: Any?) -> Bool {
            (object as? TextPosition)?.offset == offset
        }

        override var hash: Int { offset }
    }

    final class TextRange: UITextRange {
        let lo: Int
        let hi: Int

        init(_ lo: Int, _ hi: Int) {
            self.lo = lo
            self.hi = hi
        }

        override var start: UITextPosition { TextPosition(lo) }
        override var end: UITextPosition { TextPosition(hi) }
        override var isEmpty: Bool { lo >= hi }

        override func isEqual(_ object: Any?) -> Bool {
            guard let other = object as? TextRange else { return false }
            return other.lo == lo && other.hi == hi
        }

        override var hash: Int { lo &* 31 &+ hi }
    }

    final class TextSelectionRect: UITextSelectionRect {
        private let _rect: CGRect
        private let _containsStart: Bool
        private let _containsEnd: Bool

        init(_ rect: CGRect, containsStart: Bool, containsEnd: Bool) {
            _rect = rect
            _containsStart = containsStart
            _containsEnd = containsEnd
        }

        override var rect: CGRect { _rect }
        override var writingDirection: NSWritingDirection { .leftToRight }
        override var containsStart: Bool { _containsStart }
        override var containsEnd: Bool { _containsEnd }
        override var isVertical: Bool { false }
    }

    private func cPosition(_ offset: Int) -> CTextPosition {
        CTextPosition(none: false, pos: UInt(max(offset, 0)))
    }

    private func cRange(_ lo: Int, _ hi: Int) -> CTextRange {
        CTextRange(none: false, start: cPosition(lo), end: cPosition(hi))
    }
#endif
