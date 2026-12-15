import Foundation
import FoundationModels
#if os(macOS)
import Security
#endif

public typealias LbEvent = @convention(c) (UnsafeMutableRawPointer?, Int32, UnsafePointer<CChar>?) -> Void
public typealias LbTool = @convention(c) (
    UnsafeMutableRawPointer?, UnsafePointer<CChar>?, UnsafePointer<CChar>?
) -> UnsafeMutablePointer<CChar>?
public typealias LbRelease = @convention(c) (UnsafeMutablePointer<CChar>?) -> Void

let TEXT: Int32 = 0
let DONE: Int32 = 1
let FAILED: Int32 = 2
let THINKING: Int32 = 3

let ON_DEVICE = "apple-on-device"
let PRIVATE_CLOUD = "apple-private-cloud"
let PRIVATE_CLOUD_ENTITLEMENT = "com.apple.developer.private-cloud-compute"
let PRIVATE_CLOUD_WINDOW = 32768

struct Host: @unchecked Sendable {
    let ctx: UnsafeMutableRawPointer?
    let event: LbEvent
    let tool: LbTool
    let release: LbRelease

    func emit(_ kind: Int32, _ text: String) {
        text.withCString { event(ctx, kind, $0) }
    }

    func call(_ name: String, _ arguments: String) -> String {
        let answer = name.withCString { name in
            arguments.withCString { arguments in tool(ctx, name, arguments) }
        }
        guard let answer else { return "" }
        let text = String(cString: answer)
        release(answer)
        return text
    }
}

final class Running: @unchecked Sendable {
    var task: Task<Void, Never>?
}

struct Ask: Decodable {
    struct ToolSpec: Decodable {
        let name: String
        let description: String
        let parameters: String
    }
    struct Called: Decodable {
        let id: String
        let name: String
        let arguments: String
    }
    struct Answered: Decodable {
        let id: String
        let name: String
        let text: String
    }
    struct Past: Decodable {
        let said: String?
        let answered: String?
        let called: [Called]?
        let results: [Answered]?
    }
    let model: String
    let instructions: String
    let tools: [ToolSpec]
    let history: [Past]
    let prompt: String
    let reasoning: String?
}

struct Model: Encodable {
    let id: String
    let available: Bool
    let why: String?
    let window: Int
    let reasons: Bool
}

struct Unusable: Error {
    let why: String
}

@available(macOS 26.0, iOS 26.0, *)
struct HostTool: Tool {
    typealias Arguments = GeneratedContent
    typealias Output = String
    let name: String
    let description: String
    let parameters: GenerationSchema
    let host: Host

    func call(arguments: GeneratedContent) async throws -> String {
        try Task.checkCancellation()
        return host.call(name, arguments.jsonString)
    }
}

@available(macOS 26.0, iOS 26.0, *)
func tools(_ ask: Ask, _ host: Host) throws -> [HostTool] {
    try ask.tools.map { spec in
        let schema = try JSONDecoder().decode(
            GenerationSchema.self, from: Data(spec.parameters.utf8))
        return HostTool(
            name: spec.name, description: spec.description, parameters: schema, host: host)
    }
}

@available(macOS 26.0, iOS 26.0, *)
func transcript(_ ask: Ask, _ tools: [HostTool]) throws -> Transcript {
    func text(_ content: String) -> [Transcript.Segment] {
        [.text(.init(content: content))]
    }
    var entries: [Transcript.Entry] = [
        .instructions(
            .init(
                segments: text(ask.instructions),
                toolDefinitions: tools.map { .init(tool: $0) }))
    ]
    for past in ask.history {
        if let said = past.said {
            entries.append(.prompt(.init(segments: text(said))))
        }
        if let called = past.called, !called.isEmpty {
            let calls = try called.map { call in
                Transcript.ToolCall(
                    id: call.id, toolName: call.name,
                    arguments: try GeneratedContent(json: call.arguments))
            }
            entries.append(.toolCalls(.init(calls)))
        }
        for result in past.results ?? [] {
            entries.append(
                .toolOutput(
                    .init(id: result.id, toolName: result.name, segments: text(result.text))))
        }
        if let answered = past.answered, !answered.isEmpty {
            entries.append(.response(.init(assetIDs: [], segments: text(answered))))
        }
    }
    return Transcript(entries: entries)
}

func grown(_ now: String, since last: String) -> String {
    String(now.dropFirst(now.commonPrefix(with: last).count))
}

@available(macOS 27.0, iOS 27.0, *)
func thought(_ entries: ArraySlice<Transcript.Entry>) -> String {
    var all = ""
    for entry in entries {
        guard case .reasoning(let reasoning) = entry else { continue }
        for segment in reasoning.segments {
            if case .text(let text) = segment {
                all += text.content
            }
        }
    }
    return all
}

@available(macOS 26.0, iOS 26.0, *)
func respond(_ ask: Ask, _ host: Host) async throws {
    let tools = try tools(ask, host)
    let transcript = try transcript(ask, tools)
    var said = ""
    if ask.model == PRIVATE_CLOUD {
        guard #available(macOS 27.0, iOS 27.0, *) else {
            throw Unusable(why: "Private Cloud Compute needs macOS 27 or iOS 27")
        }
        let level: ContextOptions.ReasoningLevel? =
            switch ask.reasoning {
            case "low": .light
            case "medium": .moderate
            case "high": .deep
            default: nil
            }
        let session = LanguageModelSession(
            model: PrivateCloudComputeLanguageModel(), tools: tools, transcript: transcript)
        let stream = session.streamResponse(
            to: ask.prompt, options: GenerationOptions(),
            contextOptions: ContextOptions(reasoningLevel: level))
        var reasoned = ""
        for try await snapshot in stream {
            let reasoning = thought(snapshot.transcriptEntries)
            let mulled = grown(reasoning, since: reasoned)
            if !mulled.isEmpty { host.emit(THINKING, mulled) }
            reasoned = reasoning
            let more = grown(snapshot.content, since: said)
            if !more.isEmpty { host.emit(TEXT, more) }
            said = snapshot.content
        }
    } else {
        let session = LanguageModelSession(
            model: SystemLanguageModel.default, tools: tools, transcript: transcript)
        for try await snapshot in session.streamResponse(to: ask.prompt) {
            let more = grown(snapshot.content, since: said)
            if !more.isEmpty { host.emit(TEXT, more) }
            said = snapshot.content
        }
    }
}

@available(macOS 26.0, iOS 26.0, *)
func explain(_ error: Error, _ model: String) -> String {
    if let unusable = error as? Unusable {
        return unusable.why
    }
    let when = { (date: Date?) -> String in
        guard let date else { return "" }
        return "; it resets " + date.formatted(date: .abbreviated, time: .shortened)
    }
    if #available(macOS 27.0, iOS 27.0, *) {
        if let error = error as? LanguageModelError {
            switch error {
            case .contextSizeExceeded(let exceeded):
                return
                    "prompt is too long: \(exceeded.tokenCount) tokens > \(exceeded.contextSize) maximum"
            case .rateLimited(let limited):
                return "Apple's model is taking no more requests for now" + when(limited.resetDate)
            case .guardrailViolation:
                return "Apple's model wouldn't take this up: its guardrails stopped it"
            case .refusal:
                return "Apple's model declined to answer"
            case .unsupportedLanguageOrLocale:
                return "Apple's model doesn't work in this language"
            case .timeout:
                return "Apple's model took too long to answer"
            default:
                break
            }
        }
        if let error = error as? PrivateCloudComputeLanguageModel.Error {
            switch error {
            case .quotaLimitReached(let reached):
                return "Today's Private Cloud Compute requests are used up"
                    + when(reached.resetDate)
            case .networkFailure:
                return "can't reach Private Cloud Compute"
            case .serviceUnavailable:
                return "Private Cloud Compute is unavailable right now"
            @unknown default:
                break
            }
        }
    }
    if let error = error as? LanguageModelSession.GenerationError {
        switch error {
        case .exceededContextWindowSize:
            return "prompt is too long: 2 tokens > 1 maximum"
        case .guardrailViolation:
            return "Apple's model wouldn't take this up: its guardrails stopped it"
        case .rateLimited:
            return "Apple's model is taking no more requests for now"
        case .unsupportedLanguageOrLocale:
            return "Apple's model doesn't work in this language"
        case .assetsUnavailable:
            return "Apple's model isn't downloaded yet"
        default:
            break
        }
    }
    let said =
        error is DecodingError
        ? "Apple's model couldn't read what Lockbook sent: \(error)"
        : (error as NSError).localizedDescription
    if model == PRIVATE_CLOUD && !entitled() {
        return "Private Cloud Compute isn't open to this build of Lockbook: \(said)"
    }
    return said
}

func entitled() -> Bool {
    #if os(macOS)
    guard let task = SecTaskCreateFromSelf(nil) else { return false }
    let value = SecTaskCopyValueForEntitlement(task, PRIVATE_CLOUD_ENTITLEMENT as CFString, nil)
    return (value as? Bool) == true
    #else
    return true
    #endif
}

func listed() -> [Model] {
    guard #available(macOS 26.0, iOS 26.0, *) else { return [] }
    var models: [Model] = []
    if #available(macOS 27.0, iOS 27.0, *) {
        let cloud = PrivateCloudComputeLanguageModel()
        let why: String? =
            switch cloud.availability {
            case .available: entitled() ? nil : "this build of Lockbook has no leave to use it"
            case .unavailable(.deviceNotEligible): "this device can't use it"
            case .unavailable(.systemNotReady): "it isn't ready yet"
            case .unavailable: "it's unavailable"
            }
        models.append(
            Model(
                id: PRIVATE_CLOUD, available: why == nil, why: why, window: PRIVATE_CLOUD_WINDOW,
                reasons: true))
    }
    let device = SystemLanguageModel.default
    let why: String? =
        switch device.availability {
        case .available: nil
        case .unavailable(.deviceNotEligible): "this device can't run it"
        case .unavailable(.appleIntelligenceNotEnabled): "Apple Intelligence is turned off"
        case .unavailable(.modelNotReady): "it's still downloading"
        case .unavailable: "it's unavailable"
        }
    models.append(
        Model(
            id: ON_DEVICE, available: why == nil, why: why, window: device.contextSize,
            reasons: false))
    return models
}

@_cdecl("lb_apple_models")
public func lb_apple_models() -> UnsafeMutablePointer<CChar>? {
    let json = (try? JSONEncoder().encode(listed())) ?? Data("[]".utf8)
    return strdup(String(decoding: json, as: UTF8.self))
}

@_cdecl("lb_apple_respond")
public func lb_apple_respond(
    _ ask: UnsafePointer<CChar>, _ ctx: UnsafeMutableRawPointer?, _ event: LbEvent,
    _ tool: LbTool, _ release: LbRelease
) -> UnsafeMutableRawPointer {
    let host = Host(ctx: ctx, event: event, tool: tool, release: release)
    let json = Data(String(cString: ask).utf8)
    let running = Running()
    running.task = Task {
        guard #available(macOS 26.0, iOS 26.0, *) else {
            host.emit(FAILED, "Apple's models need macOS 26 or iOS 26")
            return
        }
        var model = ""
        do {
            let ask = try JSONDecoder().decode(Ask.self, from: json)
            model = ask.model
            try await respond(ask, host)
            host.emit(DONE, "")
        } catch is CancellationError {
            host.emit(FAILED, "stopped")
        } catch {
            host.emit(FAILED, explain(error, model))
        }
    }
    return Unmanaged.passRetained(running).toOpaque()
}

@_cdecl("lb_apple_stop")
public func lb_apple_stop(_ running: UnsafeMutableRawPointer) {
    let running = Unmanaged<Running>.fromOpaque(running).takeRetainedValue()
    running.task?.cancel()
}
