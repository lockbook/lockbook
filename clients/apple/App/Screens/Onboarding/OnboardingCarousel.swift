import SwiftUI

struct OnboardingCarousel: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var position = ScrollPosition(idType: Int.self)
    @State private var page = 0.0

    let width: CGFloat
    let margin: CGFloat

    private static let spacing: CGFloat = 12
    private static let peek: CGFloat = 20
    private static let cardHeight: CGFloat = 230

    private let points = OnboardingPoint.all

    private var cardWidth: CGFloat {
        max(0, width - margin * 2 - Self.peek)
    }

    private var current: Int {
        min(max(Int(page.rounded()), 0), points.count - 1)
    }

    var body: some View {
        VStack(spacing: 14) {
            ScrollView(.horizontal) {
                HStack(spacing: Self.spacing) {
                    ForEach(points) { point in
                        OnboardingCard(point: point, nearness: 1 - abs(page - Double(point.id)), current: point.id == current)
                            .frame(width: cardWidth)
                            .frame(minHeight: Self.cardHeight, maxHeight: .infinity)
                            .onTapGesture { show(point.id) }
                    }
                }
                .fixedSize(horizontal: false, vertical: true)
                .scrollTargetLayout()
            }
            .contentMargins(.horizontal, margin, for: .scrollContent)
            .scrollTargetBehavior(.viewAligned(limitBehavior: .always))
            .scrollPosition($position)
            .scrollIndicators(.hidden)
            .onScrollGeometryChange(for: Double.self) { [step = cardWidth + Self.spacing, whole = Double(points.count - 2)] geometry in
                let pages = (geometry.contentOffset.x + geometry.contentInsets.leading) / max(step, 1)
                guard pages > whole else { return pages }
                return whole + (pages - whole) * step / max(step - Self.peek, 1)
            } action: { _, new in
                page = new
            }

            dots
        }
        #if os(iOS)
        .sensoryFeedback(.selection, trigger: current)
        #endif
    }

    private var dots: some View {
        HStack(spacing: 6) {
            ForEach(points) { point in
                let nearness = min(max(1 - abs(page - Double(point.id)), 0), 1)
                Capsule()
                    .fill(Color.accentColor.opacity(0.25 + 0.75 * nearness))
                    .frame(width: 7 + 13 * nearness, height: 7)
            }
        }
        .accessibilityElement()
        .accessibilityLabel("Page")
        .accessibilityValue("\(current + 1) of \(points.count)")
        .accessibilityAdjustableAction { direction in
            switch direction {
            case .increment: show(current + 1)
            case .decrement: show(current - 1)
            @unknown default: break
            }
        }
    }

    private func show(_ id: Int) {
        guard points.indices.contains(id) else { return }
        withAnimation(reduceMotion ? nil : .snappy(duration: 0.4)) {
            position.scrollTo(id: id)
        }
    }
}

private struct OnboardingCard: View {
    @Environment(\.decryptElapsed) private var intro
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    let point: OnboardingPoint
    let nearness: Double
    let current: Bool

    private var elapsed: Double {
        if reduceMotion { return DecryptTiming.total }
        let revealed = min(max((nearness - 0.35) / 0.6, 0), 1)
        return min(intro, DecryptTiming.delay(0) + revealed * DecryptTiming.sweep)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Image(systemName: point.icon)
                .font(.system(size: 40))
                .foregroundStyle(Color.accentColor)
                .symbolEffect(.bounce, options: .nonRepeating, value: current && !reduceMotion)
                .frame(height: 48)
                .accessibilityHidden(true)

            Spacer(minLength: 14)

            Text(point.title)
                .font(.title3)
                .fontWeight(.semibold)
                .fixedSize(horizontal: false, vertical: true)

            DecryptingText(point.detail, order: 0)
                .environment(\.decryptElapsed, elapsed)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.top, 4)
        }
        .padding(20)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(.quaternary.opacity(0.5), in: .rect(cornerRadius: 24))
        .contentShape(.rect)
        .accessibilityElement(children: .combine)
    }
}
