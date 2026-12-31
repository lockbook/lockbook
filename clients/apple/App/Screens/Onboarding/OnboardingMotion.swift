import SwiftUI

struct OnboardingDipStyle: PrimitiveButtonStyle {
    let prominent: Bool

    func makeBody(configuration: Configuration) -> some View {
        DippingButton(configuration: configuration, prominent: prominent)
    }

    private struct DippingButton: View {
        @Environment(\.accessibilityReduceMotion) private var reduceMotion
        @State private var presses = 0

        let configuration: Configuration
        let prominent: Bool

        var body: some View {
            styled
                .buttonBorderShape(.capsule)
                .controlSize(.large)
                .keyframeAnimator(initialValue: 1.0, trigger: presses) { [reduceMotion] view, scale in
                    view.scaleEffect(reduceMotion ? 1 : scale)
                } keyframes: { _ in
                    CubicKeyframe(0.95, duration: 0.09)
                    SpringKeyframe(1, duration: 0.45, spring: .bouncy(duration: 0.35, extraBounce: 0.15))
                }
            #if os(iOS)
                .sensoryFeedback(.impact(weight: .light), trigger: presses)
            #endif
        }

        @ViewBuilder private var styled: some View {
            if prominent {
                button.buttonStyle(.borderedProminent)
            } else {
                button.buttonStyle(.bordered)
            }
        }

        private var button: some View {
            Button(role: configuration.role) {
                presses += 1
                configuration.trigger()
            } label: {
                configuration.label
            }
        }
    }
}

struct OnboardingRowStyle: ButtonStyle {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var hovering = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .scaleEffect(configuration.isPressed && !reduceMotion ? 0.98 : 1)
            .background(.primary.opacity(configuration.isPressed ? 0.1 : hovering ? 0.05 : 0))
            .onHover { hovering = $0 }
            .animation(.snappy(duration: 0.2), value: configuration.isPressed)
            .animation(.easeOut(duration: 0.15), value: hovering)
    }
}

private struct OnboardingShake: ViewModifier {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let failures: Int

    func body(content: Content) -> some View {
        content
            .keyframeAnimator(initialValue: 0.0, trigger: failures) { [reduceMotion] view, x in
                view.offset(x: reduceMotion ? 0 : x)
            } keyframes: { _ in
                CubicKeyframe(-7, duration: 0.07)
                CubicKeyframe(6, duration: 0.08)
                CubicKeyframe(-4, duration: 0.08)
                SpringKeyframe(0, duration: 0.25, spring: .snappy)
            }
        #if os(iOS)
            .sensoryFeedback(.error, trigger: failures)
        #endif
    }
}

private struct OnboardingStepTransition: ViewModifier {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content.transition(reduceMotion ? AnyTransition.opacity : AnyTransition(.blurReplace))
    }
}

extension View {
    func shakes(on failures: Int) -> some View {
        modifier(OnboardingShake(failures: failures))
    }

    func onboardingStepTransition() -> some View {
        modifier(OnboardingStepTransition())
    }
}

struct Confetti: View {
    let origin: CGPoint
    let started: Date

    @State private var pieces = (0 ..< 110).map { _ in Piece() }

    static let duration: TimeInterval = 3.2

    var body: some View {
        TimelineView(.animation) { timeline in
            Canvas { context, _ in
                let t = timeline.date.timeIntervalSince(started)
                for piece in pieces {
                    piece.draw(in: context, from: origin, at: t)
                }
            }
        }
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }

    private struct Piece {
        private static let colors: [Color] = [.blue, .cyan, .mint, .yellow, .orange, .pink, .purple]
        private static let drag = 3.2
        private static let fall = 190.0

        let color = colors.randomElement()!
        let round = Int.random(in: 0 ..< 4) == 0
        let size = CGSize(width: .random(in: 5 ... 8), height: .random(in: 8 ... 13))
        let angle = Double.random(in: -160 ... -20) * .pi / 180
        let speed = Double.random(in: 450 ... 1500)
        let startX = Double.random(in: -90 ... 90)
        let spin = Double.random(in: -5 ... 5)
        let tumble = Double.random(in: 5 ... 11)
        let sway = Double.random(in: 4 ... 14)
        let phase = Double.random(in: 0 ... 2 * .pi)
        let life = Double.random(in: 2.2 ... Confetti.duration)

        func draw(in context: GraphicsContext, from origin: CGPoint, at t: TimeInterval) {
            guard t >= 0, t < life else { return }
            let thrown = (1 - exp(-Self.drag * t)) / Self.drag
            let x = origin.x + startX + cos(angle) * speed * thrown + sin(t * 3 + phase) * sway * min(t, 1)
            let y = origin.y + sin(angle) * speed * thrown + Self.fall * (t - thrown)

            var piece = context
            piece.opacity = min(1, (life - t) / 0.6)
            piece.translateBy(x: x, y: y)
            piece.rotate(by: .radians(phase + spin * t))
            piece.scaleBy(x: 1, y: cos(t * tumble + phase))

            let side = round ? CGSize(width: size.width, height: size.width) : size
            let rect = CGRect(x: -side.width / 2, y: -side.height / 2, width: side.width, height: side.height)
            piece.fill(round ? Path(ellipseIn: rect) : Path(roundedRect: rect, cornerRadius: 1.5), with: .color(color))
        }
    }
}
