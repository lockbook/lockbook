import SwiftUI

struct SetAPIURLView: View {
    @Binding var apiURL: String

    @State var unsavedAPIURL = ""
    @FocusState var focused: Bool
    let defaultAPIURL: String = AppState.defaultApiUrl

    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(spacing: 10) {
            HStack {
                Text("API URL")
                    .bold()

                Spacer()

                #if os(macOS)
                    SheetCloseButton()
                #endif
            }

            TextField("\(defaultAPIURL)", text: $unsavedAPIURL)
                .textFieldStyle(.roundedBorder)
                .autocorrectionDisabled()
                .autocapitalizationDisabled()
                .focused($focused)
                .onAppear {
                    focused = true
                }
                .onSubmit {
                    apiURL = unsavedAPIURL
                    dismiss()
                }
                .padding(.bottom, 20)

            Button {
                apiURL = unsavedAPIURL
                dismiss()
            } label: {
                Text("Save")
                    .frame(maxWidth: .infinity)
            }
            .buttonStyle(.bordered)
        }
        .padding(.horizontal)
        .padding(.vertical)
        .frame(maxHeight: .infinity, alignment: .top)
    }
}
