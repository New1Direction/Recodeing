import Foundation

// Prints what the menu bar would send, and what it would say about three answers, as JSON.
@main
struct AgentStartTests {
    static func answer(_ code: Int, _ body: String) -> [String: String] {
        let url = URL(string: "http://127.0.0.1:1")!
        let response = HTTPURLResponse(url: url, statusCode: code, httpVersion: nil, headerFields: nil)
        return text(AgentStart.problem(Data(body.utf8), response, nil))
    }

    static func text(_ problem: AgentStart.Problem?) -> [String: String] {
        problem.map { ["title": $0.title, "detail": $0.detail] } ?? [:]
    }

    static func main() throws {
        let request = AgentStart.request(
            origin: "http://127.0.0.1:4100", token: "t", prompt: "Fix it")!
        let body = try JSONSerialization.jsonObject(with: request.httpBody!)
        let found: [String: Any] = [
            "url": request.url!.absoluteString, "method": request.httpMethod!,
            "headers": request.allHTTPHeaderFields!, "body": body,
            "started": answer(200, "{}"), "empty": answer(403, ""),
            "refused": answer(400, "{\"message\": \"No room left.\"}"),
            "silent": text(AgentStart.problem(nil, nil, URLError(.timedOut))),
        ]
        FileHandle.standardOutput.write(try JSONSerialization.data(withJSONObject: found))
    }
}
