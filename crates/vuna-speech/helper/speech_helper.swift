// vuna-speech-helper: Apple's on-device speech recognition for vuna's "Make subtitles".
//
// The speech framework has only a Swift API, so vuna runs this small program beside it and talks
// to it over pipes (the approach of voice-shell's speech_helper). Audio never leaves the Mac:
// the helper reads WAV files vuna wrote to the temporary folder and answers with text.
//
// Usage
//   vuna-speech-helper --check
//       One line: {"analyzer":bool,"legacy":bool,"locales":["ja-JP",...]} and exits.
//   vuna-speech-helper --locale ja-JP [--legacy]
//       Prints {"ready":true,"locale":"ja-JP","engine":"analyzer"|"legacy"} once the model for the
//       language is there (macOS may download it the first time), or {"error":"..."} and exits.
//       Then reads one WAV path per line from stdin. For each it prints
//         {"piece":"text","start":1.2,"end":1.9}    a run of the transcript, seconds in the file
//         {"progress":12.5}                        seconds of the file done
//         {"done":true}                            the end of that file
//       or {"error":"..."}. An empty line or end of input quits.
//
// macOS 26 and later use SpeechAnalyzer and SpeechTranscriber, which need no permission (they run
// on the audio they are handed, not on the microphone). Older systems, or `--legacy`, use
// SFSpeechRecognizer with `requiresOnDeviceRecognition`, which asks the user for permission once
// (the text is vuna's NSSpeechRecognitionUsageDescription).

import AVFoundation
import Foundation
import Speech

func emit(_ object: [String: Any]) {
    guard let data = try? JSONSerialization.data(withJSONObject: object),
        var line = String(data: data, encoding: .utf8)
    else { return }
    line += "\n"
    FileHandle.standardOutput.write(line.data(using: .utf8)!)
}

func argument(_ name: String) -> String? {
    let args = CommandLine.arguments
    guard let i = args.firstIndex(of: name), i + 1 < args.count else { return nil }
    return args[i + 1]
}

func analyzerAvailable() -> Bool {
    #if compiler(>=6.2)
        if #available(macOS 26, *) {
            return SpeechTranscriber.isAvailable
        }
    #endif
    return false
}

// MARK: SpeechAnalyzer (macOS 26)

#if compiler(>=6.2)
    @available(macOS 26, *)
    enum Analyzer {
        static func transcriber(_ locale: Locale) -> SpeechTranscriber {
            SpeechTranscriber(
                locale: locale,
                transcriptionOptions: [],
                reportingOptions: [],
                attributeOptions: [.audioTimeRange])
        }

        static func prepare(_ wanted: String) async -> Locale? {
            guard
                let locale = await SpeechTranscriber.supportedLocale(
                    equivalentTo: Locale(identifier: wanted))
            else {
                emit(["error": "unsupported-locale", "locale": wanted])
                return nil
            }
            do {
                if let request = try await AssetInventory.assetInstallationRequest(
                    supporting: [transcriber(locale)])
                {
                    emit(["installing": true])
                    try await request.downloadAndInstall()
                }
            } catch {
                emit(["error": "The speech model for \(wanted) could not be installed: \(error)"])
                return nil
            }
            return locale
        }

        static func supportedLocales() async -> [String] {
            await SpeechTranscriber.supportedLocales.map { $0.identifier(.bcp47) }
        }

        /// One file. A transcriber and an analyzer per file: `results` ends with the analysis.
        static func transcribe(path: String, locale: Locale) async throws {
            let module = transcriber(locale)
            let analyzer = SpeechAnalyzer(modules: [module])
            let collector = Task {
                for try await result in module.results where result.isFinal {
                    let text = result.text
                    var said = false
                    for run in text.runs {
                        let piece = String(text[run.range].characters)
                        if piece.isEmpty { continue }
                        if let range = run.audioTimeRange {
                            emit([
                                "piece": piece, "start": range.start.seconds,
                                "end": range.end.seconds,
                            ])
                            said = true
                        }
                    }
                    // A result without per-run times: the result's own range.
                    if !said {
                        let piece = String(text.characters)
                        if !piece.isEmpty {
                            emit([
                                "piece": piece, "start": result.range.start.seconds,
                                "end": result.range.end.seconds,
                            ])
                        }
                    }
                    emit(["progress": result.range.end.seconds])
                }
            }
            let file = try AVAudioFile(forReading: URL(fileURLWithPath: path))
            if let last = try await analyzer.analyzeSequence(from: file) {
                try await analyzer.finalizeAndFinish(through: last)
            } else {
                await analyzer.cancelAndFinishNow()
            }
            try await collector.value
        }
    }
#endif

// MARK: SFSpeechRecognizer (before macOS 26)

enum Legacy {
    static func authorized() async -> Bool {
        if SFSpeechRecognizer.authorizationStatus() == .authorized { return true }
        return await withCheckedContinuation { done in
            SFSpeechRecognizer.requestAuthorization { status in
                done.resume(returning: status == .authorized)
            }
        }
    }

    static func recognizer(_ wanted: String) async -> SFSpeechRecognizer? {
        guard let r = SFSpeechRecognizer(locale: Locale(identifier: wanted)) else {
            emit(["error": "unsupported-locale", "locale": wanted])
            return nil
        }
        guard r.supportsOnDeviceRecognition else {
            emit(["error": "unsupported-locale", "locale": wanted])
            return nil
        }
        guard await authorized() else {
            emit(["error": "not-authorized"])
            return nil
        }
        return r
    }

    static func transcribe(path: String, recognizer: SFSpeechRecognizer) async throws {
        let request = SFSpeechURLRecognitionRequest(url: URL(fileURLWithPath: path))
        request.requiresOnDeviceRecognition = true
        request.shouldReportPartialResults = false
        if #available(macOS 13, *) {
            request.addsPunctuation = true
        }
        let result: SFSpeechRecognitionResult = try await withCheckedThrowingContinuation {
            done in
            var finished = false
            recognizer.recognitionTask(with: request) { result, error in
                if finished { return }
                if let error {
                    finished = true
                    done.resume(throwing: error)
                } else if let result, result.isFinal {
                    finished = true
                    done.resume(returning: result)
                }
            }
        }
        for segment in result.bestTranscription.segments {
            emit([
                "piece": segment.substring, "start": segment.timestamp,
                "end": segment.timestamp + segment.duration,
            ])
        }
    }
}

// MARK: main

@main
struct SpeechHelper {
    static func main() async {
        let args = CommandLine.arguments
        if args.contains("--check") {
            var locales: [String] = []
            #if compiler(>=6.2)
                if #available(macOS 26, *), analyzerAvailable() {
                    locales = await Analyzer.supportedLocales()
                }
            #endif
            if locales.isEmpty {
                locales = SFSpeechRecognizer.supportedLocales().map { $0.identifier }
            }
            emit([
                "analyzer": analyzerAvailable(),
                "legacy": SFSpeechRecognizer(locale: Locale(identifier: "en-US")) != nil,
                "locales": locales.sorted(),
            ])
            return
        }
        let wanted = argument("--locale") ?? "en-US"
        let legacy = args.contains("--legacy") || !analyzerAvailable()

        if !legacy {
            #if compiler(>=6.2)
                if #available(macOS 26, *) {
                    guard let locale = await Analyzer.prepare(wanted) else { exit(1) }
                    emit([
                        "ready": true, "locale": locale.identifier(.bcp47), "engine": "analyzer",
                    ])
                    while let path = next() {
                        do {
                            try await Analyzer.transcribe(path: path, locale: locale)
                            emit(["done": true])
                        } catch {
                            emit(["error": "\(error)"])
                        }
                    }
                    return
                }
            #endif
        }
        guard let recognizer = await Legacy.recognizer(wanted) else { exit(1) }
        emit(["ready": true, "locale": recognizer.locale.identifier, "engine": "legacy"])
        while let path = next() {
            do {
                try await Legacy.transcribe(path: path, recognizer: recognizer)
                emit(["done": true])
            } catch {
                emit(["error": "\(error)"])
            }
        }
    }

    /// The next WAV path, or nil at an empty line or the end of input.
    static func next() -> String? {
        guard let line = readLine(strippingNewline: true) else { return nil }
        let path = line.trimmingCharacters(in: .whitespaces)
        return path.isEmpty ? nil : path
    }
}
