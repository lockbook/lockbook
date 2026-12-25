import SwiftUI
import SwiftWorkspace

struct CreateFileSheet: View {
    @Environment(\.dismiss) private var dismiss
    @Environment(FilesModel.self) private var filesModel
    @Environment(HomeState.self) private var homeState
    @Environment(WorkspaceInputState.self) private var workspaceInput
    @Environment(WorkspaceOutputState.self) private var workspaceOutput
    #if os(iOS)
        @Environment(\.horizontalSizeClass) private var horizontalSizeClass
        @Environment(\.verticalSizeClass) private var verticalSizeClass
    #endif

    enum Mode {
        case create(location: LocationChoice)
        case rename(File)
    }

    let fileTreeModel: FileTreeModel
    let renameTarget: File?

    init(fileTreeModel: FileTreeModel, mode: Mode = .create(location: .root)) {
        self.fileTreeModel = fileTreeModel

        switch mode {
        case let .create(location):
            renameTarget = nil
            _location = State(initialValue: location)

            if let last = NewFileType.lastCreated {
                _type = State(initialValue: last)
            } else {
                _picking = State(initialValue: true)
            }
        case let .rename(file):
            renameTarget = file

            let (base, ext) = Self.splitName(file)
            _name = State(initialValue: base)
            _renameExt = State(initialValue: ext)
        }
    }

    @State private var type: NewFileType = .markdown
    @State private var picking = false
    @State private var renameExt: String? = nil
    @State private var name = Self.defaultName
    @State private var lastAutoName = Self.defaultName
    @State private var selection: TextSelection? = nil
    @State private var location: LocationChoice = .root
    @State private var showFolderPicker = false
    @State private var error = ""
    #if os(iOS)
        @State private var headerHeight: CGFloat = 0
        @State private var stageHeight: CGFloat = 0
        @State private var footerHeight: CGFloat = 0
        @State private var sheetWidth: CGFloat? = nil
        @State private var clearOfBars = false
    #endif
    @FocusState private var nameFocused: Bool

    static var defaultName: String {
        Date.now.formatted(
            Date.ISO8601FormatStyle(timeZone: .current).year().month().day().dateSeparator(.dash)
        )
    }

    var body: some View {
        VStack(spacing: 0) {
            gap(Self.barGap)

            header
            #if os(iOS)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { headerHeight = $0 }
            #endif

            gap(Self.barGap)

            gap(Self.stageGap)
                .overlay(alignment: .top) { edgeDivider }

            scrollingStage

            gap(Self.stageGap)
                .overlay(alignment: .bottom) { edgeDivider }

            gap(Self.barGap)

            footer
            #if os(iOS)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { footerHeight = $0 }
            #endif

            gap(Self.barGap)
        }
        #if os(iOS)
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { sheetWidth = $0 }
            .background { barProbe }
            .ignoresSafeArea(.container, edges: bleeds ? .horizontal : [])
        #endif
        .onAppear {
            if let renameTarget, let parent = filesModel.idsToFiles[renameTarget.parent] {
                location = parent.isRoot ? .root : .custom(parent)
            }

            refreshAutoName()
        }
        .onChange(of: location) {
            error = ""
            refreshAutoName()
        }
        .onChange(of: type) {
            error = ""
            refreshAutoName()
        }
        .onChange(of: name) {
            error = ""
        }
        #if os(iOS)
            .onChange(of: nameFocused) { _, focused in
                if focused {
                    selection = TextSelection(range: name.startIndex ..< name.endIndex)
                }
            }
        #endif
        .sheet(isPresented: $showFolderPicker) {
            FolderPickerSheet(fileTreeModel: fileTreeModel, selection: customFolder) { folder in
                location = .custom(folder)
            }
        }
        #if os(iOS)
            .frame(idealWidth: Self.wideWidth, maxWidth: Self.wideWidth)
            .presentationDetents([.height(headerHeight + stageHeight + footerHeight + Self.gaps)])
            .presentationSizing(.fitted)
        #else
            .fixedSize(horizontal: false, vertical: true)
            .frame(width: Self.wideWidth)
        #endif
    }

    private static let barGap: CGFloat = 14
    private static let stageGap: CGFloat = 20
    private static let gaps = 4 * barGap + 2 * stageGap

    private func gap(_ height: CGFloat) -> some View {
        Color.clear
            .frame(minHeight: height / 2, idealHeight: height, maxHeight: height)
    }

    private var edgeDivider: some View {
        Divider()
            .ignoresSafeArea(.container, edges: .horizontal)
    }

    @ViewBuilder
    private var stage: some View {
        if picking {
            typePicker
        } else {
            form
        }
    }

    @ViewBuilder
    private var scrollingStage: some View {
        #if os(iOS)
            ScrollView {
                stage
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { stageHeight = $0 }
            }
            .scrollBounceBehavior(.basedOnSize)
            .frame(idealHeight: stageHeight, maxHeight: stageHeight)
            .layoutPriority(1)
        #else
            stage
        #endif
    }

    private static let wideWidth: CGFloat = 620
    private static let wideThreshold: CGFloat = 500

    private var wide: Bool {
        #if os(iOS)
            if let sheetWidth {
                sheetWidth >= Self.wideThreshold
            } else {
                horizontalSizeClass == .regular
            }
        #else
            true
        #endif
    }

    #if os(iOS)
        private var bleeds: Bool {
            picking && clearOfBars && verticalSizeClass == .regular
        }

        private var barProbe: some View {
            Color.clear
                .onGeometryChange(for: Bool.self) { proxy in
                    guard #available(iOS 27.1, *) else { return false }

                    let bounds = CGRect(origin: .zero, size: proxy.size)

                    return !proxy.reservedRegions(kind: .occlusion).contains {
                        $0.isActive && $0.frame.intersects(bounds)
                    }
                } action: { clearOfBars = $0 }
                .ignoresSafeArea(.container, edges: .horizontal)
        }
    #endif

    private var header: some View {
        HStack(spacing: 10) {
            if !picking, renameTarget == nil {
                Button(action: showPicker) {
                    Image(systemName: "chevron.left")
                        .font(.body.weight(.semibold))
                        .frame(width: 24, height: 24)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .foregroundStyle(.secondary)
                .accessibilityLabel("Back")
            }

            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.title3)
                    .fontWeight(.semibold)

                if let subtitle {
                    Text(subtitle)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
            }

            Spacer(minLength: 0)

            SheetCloseButton()
        }
        .padding(.horizontal, 20)
    }

    private var title: String {
        if renameTarget != nil {
            return "Rename"
        }

        return picking ? "New File" : type.title
    }

    private var subtitle: String? {
        if let renameTarget {
            return renameTarget.name
        }

        return picking ? nil : type.summary
    }

    private var typePicker: some View {
        let types = NewFileType.cards(isBeta: AppState.lb.isBeta)

        return Group {
            if wide {
                HStack(spacing: 12) {
                    ForEach(types) { cardType in
                        typeCard(cardType)
                            .frame(maxWidth: 136)
                    }
                }
                .frame(maxWidth: .infinity)
            } else {
                LazyVGrid(
                    columns: Array(
                        repeating: GridItem(.flexible(), spacing: 12),
                        count: types.count == 3 ? 3 : 2
                    ),
                    spacing: 12
                ) {
                    ForEach(types) { cardType in
                        typeCard(cardType)
                    }
                }
            }
        }
        .padding(.horizontal, 20)
    }

    private func typeCard(_ cardType: NewFileType) -> some View {
        TypeCard(type: cardType, highlighted: cardType == type, artHeight: wide ? 116 : 84) {
            choose(cardType)
        }
        .keyboardShortcut(cardType == type ? .defaultAction : nil)
    }

    private var form: some View {
        VStack(alignment: .leading, spacing: 14) {
            if renameTarget == nil {
                typeRow
            }

            VStack(alignment: .leading, spacing: 6) {
                fieldLabel("Name")

                nameField

                if !error.isEmpty {
                    Text(error)
                        .font(.footnote)
                        .foregroundStyle(.red)
                        .lineLimit(2)
                }
            }

            locationRow
        }
        .padding(.horizontal, 20)
        .onAppear(perform: focusName)
    }

    private var typeRow: some View {
        Button(action: showPicker) {
            HStack(spacing: 12) {
                Image(systemName: type.symbol)
                    .font(.title3)
                    .symbolRenderingMode(.hierarchical)
                    .foregroundStyle(type.tint)
                    .frame(width: 36, height: 36)
                    .background(RoundedRectangle(cornerRadius: 8).fill(type.tint.opacity(0.12)))

                Text(type.rowLabel)
                    .fontWeight(.medium)
                    .foregroundStyle(Color.primary)
                    .multilineTextAlignment(.leading)

                Spacer(minLength: 0)

                Text("Change")
            }
            .padding(10)
            .background(RoundedRectangle(cornerRadius: 10).fill(Color.secondary.opacity(0.06)))
            .overlay(RoundedRectangle(cornerRadius: 10).strokeBorder(Color.secondary.opacity(0.2)))
            .contentShape(RoundedRectangle(cornerRadius: 10))
        }
        .buttonStyle(.borderless)
    }

    private var nameField: some View {
        HStack(spacing: 2) {
            TextField("Name", text: $name, selection: $selection)
                .textFieldStyle(.plain)
                .autocapitalizationDisabled()
                .focused($nameFocused)
                .onSubmit(submit)

            if let ext = displayExt {
                Text(ext)
                    .foregroundStyle(.secondary)
            }

            #if os(iOS)
                if nameFocused, !name.isEmpty {
                    Button {
                        selection = nil
                        name = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .foregroundStyle(.tertiary)
                    }
                    .buttonStyle(.plain)
                    .padding(.leading, 4)
                }
            #endif
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 9)
        .background(RoundedRectangle(cornerRadius: 8).fill(Color.gray.opacity(0.12)))
        #if os(macOS)
            .overlay(
                RoundedRectangle(cornerRadius: 8)
                    .strokeBorder(nameFocused ? Color.accentColor : .clear, lineWidth: 2)
            )
        #endif
    }

    private func fieldLabel(_ text: String) -> some View {
        Text(text)
            .font(.subheadline)
            .fontWeight(.medium)
    }

    private var locationRow: some View {
        VStack(alignment: .leading, spacing: 8) {
            fieldLabel("Location")

            ChipFlow(spacing: 8) {
                locationChip("Home", systemImage: "house", isSelected: location == .root) {
                    location = .root
                }

                if let doc = openDocFile, alongsideFolder != nil, doc.id != renameTarget?.id {
                    locationChip(
                        "Alongside \(doc.name)",
                        systemImage: FileIconHelper.docNameToSystemImageName(name: doc.name),
                        isSelected: location == .alongside
                    ) {
                        location = .alongside
                    }
                }

                locationChip(
                    customChipLabel,
                    systemImage: "folder",
                    isSelected: customFolder != nil
                ) {
                    showFolderPicker = true
                }
            }
        }
    }

    private func locationChip(
        _ title: String, systemImage: String, isSelected: Bool, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            Label(title, systemImage: systemImage)
                .font(.callout)
                .lineLimit(1)
                .truncationMode(.middle)
                .padding(.horizontal, 10)
                .padding(.vertical, 6)
                .foregroundStyle(isSelected ? Color.accentColor : .primary)
                .background(
                    RoundedRectangle(cornerRadius: 7).fill(
                        isSelected ? Color.accentColor.opacity(0.12) : Color.clear
                    )
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 7).strokeBorder(
                        isSelected ? Color.accentColor.opacity(0.5) : Color.secondary.opacity(0.3)
                    )
                )
                .contentShape(RoundedRectangle(cornerRadius: 7))
        }
        .buttonStyle(.plain)
    }

    @ViewBuilder
    private var footer: some View {
        if picking {
            Button("Other…") {
                choose(.other)
            }
            .buttonStyle(.plain)
            .foregroundStyle(.secondary)
            .frame(maxWidth: .infinity)
        } else {
            HStack(spacing: 10) {
                if wide {
                    Spacer(minLength: 0)
                }

                Button {
                    dismiss()
                } label: {
                    Text("Cancel")
                        .frame(maxWidth: wide ? nil : .infinity)
                }
                .buttonStyle(.bordered)

                Button(action: submit) {
                    Text(renameTarget == nil ? "Create" : "Save")
                        .frame(maxWidth: wide ? nil : .infinity)
                }
                .buttonStyle(.borderedProminent)
                .disabled(name.isEmpty)
            }
            .controlSize(.large)
            .padding(.horizontal, 20)
        }
    }

    private var openDocFile: File? {
        workspaceOutput.openDoc.flatMap { filesModel.idsToFiles[$0] }
    }

    private var alongsideFolder: File? {
        openDocFile.flatMap { filesModel.idsToFiles[$0.parent] }
    }

    private var customFolder: File? {
        guard case let .custom(folder) = location else {
            return nil
        }

        return folder
    }

    private var customChipLabel: String {
        guard let customFolder else {
            return "Choose…"
        }

        return customFolder.isRoot ? "Home" : customFolder.name
    }

    private var destination: File? {
        switch location {
        case .root: filesModel.root
        case .alongside: alongsideFolder ?? filesModel.root
        case let .custom(folder): folder
        }
    }

    private var displayExt: String? {
        renameTarget == nil ? type.ext : renameExt
    }

    private static func splitName(_ file: File) -> (String, String?) {
        guard !file.isFolder,
              let dot = file.name.lastIndex(of: "."),
              dot != file.name.startIndex
        else {
            return (file.name, nil)
        }

        return (String(file.name[..<dot]), String(file.name[dot...]))
    }

    private func choose(_ newType: NewFileType) {
        withAnimation(.snappy) {
            type = newType
            picking = false
        }
    }

    private func showPicker() {
        withAnimation(.snappy) {
            picking = true
        }
    }

    private func focusName() {
        nameFocused = true
        #if os(macOS)
            selection = TextSelection(range: name.startIndex ..< name.endIndex)
        #endif
    }

    private func refreshAutoName() {
        guard renameTarget == nil, name == lastAutoName, let parent = destination else {
            return
        }

        let desired = Self.defaultName + (type.ext ?? "")

        guard case let .success(next) = AppState.lb.nextName(parent: parent.id, desired: desired) else {
            return
        }

        var base = next
        if let ext = type.ext, base.hasSuffix(ext) {
            base = String(base.dropLast(ext.count))
        }

        guard base != name else {
            return
        }

        selection = nil
        name = base
        lastAutoName = base

        if nameFocused {
            selection = TextSelection(range: name.startIndex ..< name.endIndex)
        }
    }

    private func submit() {
        if let renameTarget {
            save(renameTarget)
        } else {
            create()
        }
    }

    private func save(_ file: File) {
        guard !name.isEmpty, let dest = destination else {
            return
        }

        let fullName = name + (renameExt ?? "")

        if fullName != file.name {
            if case let .failure(err) = AppState.lb.renameFile(id: file.id, newName: fullName) {
                error = err.msg
                return
            }

            workspaceInput.fileOpCompleted(fileOp: .Rename(id: file.id, newName: fullName))
        }

        if dest.id != file.parent {
            guard filesModel.moveFiles([file], into: dest) else {
                error = "Cannot move \"\(fullName)\" into \"\(dest.isRoot ? "Home" : dest.name)\""
                filesModel.loadFiles()
                return
            }
        } else {
            filesModel.loadFiles()
        }

        dismiss()
    }

    private func create() {
        guard !name.isEmpty, let parent = destination else {
            return
        }

        let fullName = name + (type.ext ?? "")
        let fileType: FileType = type == .folder ? .folder : .document

        switch AppState.lb.createFile(name: fullName, parent: parent.id, fileType: fileType) {
        case let .success(file):
            if type != .folder {
                NewFileType.lastCreated = type
            }
            filesModel.loadFiles()

            if !file.isFolder {
                workspaceInput.openFile(id: file.id, focus: true)
                homeState.compactColumn = .detail
            }

            dismiss()
        case let .failure(err):
            error = err.msg
        }
    }
}

private struct TypeCard: View {
    let type: NewFileType
    let highlighted: Bool
    let artHeight: CGFloat
    let action: () -> Void

    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            VStack(alignment: .leading, spacing: 0) {
                Image(systemName: type.symbol)
                    .font(.system(size: artHeight * 0.36))
                    .symbolRenderingMode(.hierarchical)
                    .foregroundStyle(type.tint)
                    .frame(maxWidth: .infinity)
                    .frame(height: artHeight)
                    .background(type.tint.opacity(hovering ? 0.14 : 0.08))

                Divider()

                VStack(alignment: .leading, spacing: 2) {
                    Text(type.label)
                        .font(.headline)
                        .foregroundStyle(.primary)

                    Text(type.caption)
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
                .lineLimit(1)
                .padding(.horizontal, 12)
                .padding(.vertical, 10)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .background(.background)
            .clipShape(RoundedRectangle(cornerRadius: 10))
            .overlay(
                RoundedRectangle(cornerRadius: 10).strokeBorder(
                    highlighted ? Color.accentColor : Color.secondary.opacity(0.25),
                    lineWidth: highlighted ? 2 : 1
                )
            )
            .contentShape(RoundedRectangle(cornerRadius: 10))
        }
        .buttonStyle(TypeCardButtonStyle())
        .onHover { hovering = $0 }
        .accessibilityLabel("\(type.label), \(type.caption)")
    }
}

private struct TypeCardButtonStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed ? 0.97 : 1)
            .animation(.snappy(duration: 0.15), value: configuration.isPressed)
    }
}

enum LocationChoice: Equatable {
    case root
    case alongside
    case custom(File)

    init(folder: File) {
        self = folder.isRoot ? .root : .custom(folder)
    }
}

enum NewFileType: String, CaseIterable, Identifiable {
    case markdown
    case drawing
    case thread
    case folder
    case other

    static func cards(isBeta: Bool) -> [Self] {
        [.markdown, .drawing, .thread, .folder].filter { isBeta || $0 != .thread }
    }

    private static let lastCreatedKey = "lastNewFileType"

    static var lastCreated: Self? {
        get {
            guard let saved = UserDefaults.standard.string(forKey: lastCreatedKey).flatMap(Self.init),
                  saved != .folder,
                  saved != .thread || AppState.lb.isBeta
            else {
                return nil
            }

            return saved
        }
        set {
            UserDefaults.standard.set(newValue?.rawValue, forKey: lastCreatedKey)
        }
    }

    var id: Self {
        self
    }

    var label: String {
        switch self {
        case .markdown: "Note"
        case .drawing: "Drawing"
        case .thread: "Thread"
        case .folder: "Folder"
        case .other: "Other"
        }
    }

    var title: String {
        switch self {
        case .other: "New File"
        default: "New \(label)"
        }
    }

    var summary: String {
        switch self {
        case .markdown: "Markdown document"
        case .drawing: "SVG drawing"
        case .thread: "Conversation with an agent"
        case .folder: "Directory"
        case .other: "Type the full name, extension included"
        }
    }

    var caption: String {
        ext ?? "Directory"
    }

    var rowLabel: String {
        switch self {
        case .folder: "Folder"
        case .other: "Other file type"
        default: "\(label) (\(ext ?? ""))"
        }
    }

    var symbol: String {
        switch self {
        case .markdown: "doc.text"
        case .drawing: "scribble.variable"
        case .thread: "bubble.left.and.bubble.right"
        case .folder: "folder.fill"
        case .other: "doc"
        }
    }

    var tint: Color {
        switch self {
        case .markdown: .blue
        case .drawing: .orange
        case .thread: .purple
        case .folder: .cyan
        case .other: .gray
        }
    }

    var ext: String? {
        switch self {
        case .markdown: ".md"
        case .drawing: ".svg"
        case .thread: ".thread"
        case .folder: nil
        case .other: nil
        }
    }
}

#Preview {
    Color.clear
        .sheet(isPresented: .constant(true)) {
            CreateFileSheet(fileTreeModel: .preview)
        }
        .environment(FilesModel.preview)
        .environment(HomeState())
        .environment(WorkspaceInputState.preview)
        .environment(WorkspaceOutputState.preview)
}
