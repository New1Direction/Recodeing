import Foundation

/// Starting a remote agent from the menu bar: what is asked of the dashboard, and what its answer means.
enum AgentStart {
    struct Problem {
        let title: String
        let detail: String
    }

    static func request(origin: String, token: String, prompt: String) -> URLRequest? {
        guard let url = URL(string: origin + "/api/orbs/launch") else { return nil }
        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        // The dashboard refuses a change that does not name the page it comes from.
        request.setValue(origin, forHTTPHeaderField: "Origin")
        if !token.isEmpty {
            request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        }
        request.httpBody = try? JSONSerialization.data(withJSONObject: [
            "prompt": prompt,
            "driver": "local_orb",
        ])
        return request
    }

    /// Why the agent did not start, or that nobody knows; `nil` when the dashboard is starting it.
    static func problem(_ data: Data?, _ response: URLResponse?, _ error: Error?) -> Problem? {
        guard error == nil, let answer = response as? HTTPURLResponse else {
            let reason = error?.localizedDescription ?? "The dashboard did not answer."
            return Problem(
                title: "The remote agent may not have started",
                detail: "\(reason) Look in the dashboard before you try again.")
        }
        if (200..<300).contains(answer.statusCode) { return nil }
        let said = data.flatMap { try? JSONSerialization.jsonObject(with: $0) } as? [String: Any]
        return Problem(
            title: "The remote agent did not start",
            detail: said?["message"] as? String
                ?? "The dashboard answered with status \(answer.statusCode).")
    }
}
