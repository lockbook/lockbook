import SwiftUI

enum DecryptTiming {
    static let sweep = 0.8
    static let churn = 0.055
    static let total = 1.5

    static func delay(_ order: Int) -> Double {
        0.3 + Double(order) * 0.15
    }
}

private struct DecryptRenderer: TextRenderer {
    let elapsed: Double
    let delay: Double
    let text: [UInt16]

    func draw(layout: Text.Layout, in context: inout GraphicsContext) {
        let progress = (elapsed - delay) / DecryptTiming.sweep
        guard progress < 1 else {
            for line in layout {
                context.draw(line)
            }
            return
        }

        let glyphs = layout.flatMap { line in line.flatMap { run in zip(run, run.characterIndices).map { ($0, $1) } } }
        guard let first = glyphs.map(\.1).min() else { return }

        let slots = glyphs.map { slice, index in
            Slot(slice: slice, bounds: slice.typographicBounds, scrambles: isLetter(at: first.distance(to: index)))
        }
        let letters = slots.filter(\.scrambles).sorted { $0.bounds.width < $1.bounds.width }
        let tick = Int(elapsed / DecryptTiming.churn)

        for (index, slot) in slots.enumerated() {
            let position = (Double(index) + noise(index, 0)) / Double(slots.count)
            if !slot.scrambles || position <= progress {
                context.draw(slot.slice)
                continue
            }

            let stand = standIn(for: slot, from: letters, at: noise(index, tick + 1))
            var glyph = context
            glyph.opacity = 0.45
            glyph.translateBy(
                x: slot.bounds.rect.midX - stand.bounds.rect.midX,
                y: slot.bounds.origin.y - stand.bounds.origin.y
            )
            glyph.draw(stand.slice)
        }
    }

    private struct Slot {
        let slice: Text.Layout.RunSlice
        let bounds: Text.Layout.TypographicBounds
        let scrambles: Bool
    }

    private func isLetter(at offset: Int) -> Bool {
        guard text.indices.contains(offset), let scalar = Unicode.Scalar(text[offset]) else { return false }
        return CharacterSet.alphanumerics.contains(scalar)
    }

    private func standIn(for slot: Slot, from letters: [Slot], at random: Double) -> Slot {
        let reach = max(2, letters.count / 5)
        let center = letters.firstIndex { $0.bounds.width >= slot.bounds.width } ?? letters.count - 1
        let low = max(0, center - reach), high = min(letters.count - 1, center + reach)
        return letters[low + Int(random * Double(high - low + 1))]
    }

    private func noise(_ index: Int, _ tick: Int) -> Double {
        var x = UInt64(truncatingIfNeeded: index &* 7919 &+ tick &* 104_729 &+ text.count) &+ 0x9E37_79B9_7F4A_7C15
        x = (x ^ (x >> 30)) &* 0xBF58_476D_1CE4_E5B9
        x = (x ^ (x >> 27)) &* 0x94D0_49BB_1331_11EB
        return Double((x ^ (x >> 31)) >> 11) / Double(1 << 53)
    }
}

struct DecryptIntro<Content: View>: View {
    @Environment(OnboardingModel.self) private var model
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    @ViewBuilder let content: Content

    var body: some View {
        TimelineView(.animation(paused: model.introStarted == nil || model.introFinished)) { timeline in
            content.environment(\.decryptElapsed, elapsed(at: timeline.date))
        }
        .task { await model.playIntro() }
    }

    private func elapsed(at date: Date) -> Double {
        if reduceMotion || model.introFinished { return DecryptTiming.total }
        return model.introStarted.map { max(0, date.timeIntervalSince($0)) } ?? 0
    }
}

extension EnvironmentValues {
    @Entry var decryptElapsed = DecryptTiming.total
}

struct DecryptingText: View {
    @Environment(\.decryptElapsed) private var elapsed

    let text: String
    let order: Int

    init(_ text: String, order: Int) {
        self.text = text
        self.order = order
    }

    var body: some View {
        Text(text)
            .textRenderer(DecryptRenderer(
                elapsed: elapsed,
                delay: DecryptTiming.delay(order),
                text: Array(text.utf16)
            ))
    }
}
