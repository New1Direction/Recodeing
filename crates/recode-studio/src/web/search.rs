//! Web search through the service the person set up.

use super::{TIMEOUT, WebError, reason};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchService {
    Brave,
    Tavily,
    Exa,
    Searxng,
}

/// A search service with its key and, for SearXNG or tests, its address.
#[derive(Clone)]
pub struct Search {
    pub service: SearchService,
    pub key: Option<String>,
    pub url: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Hit {
    pub title: String,
    pub url: String,
    pub text: String,
    pub published: String,
}

impl Search {
    /// Where the query goes, so the gate can be told.
    pub fn address(&self) -> Result<String, WebError> {
        let fixed = match self.service {
            SearchService::Brave => "https://api.search.brave.com/res/v1/web/search",
            SearchService::Tavily => "https://api.tavily.com/search",
            SearchService::Exa => "https://api.exa.ai/search",
            SearchService::Searxng => "",
        };
        match (&self.url, fixed) {
            (Some(url), _) if self.service == SearchService::Searxng => {
                Ok(format!("{}/search", url.trim_end_matches('/')))
            }
            (Some(url), _) => Ok(url.clone()),
            (None, "") => Err(WebError::Address(
                "`web.search_url` is needed for searxng".into(),
            )),
            (None, fixed) => Ok(fixed.into()),
        }
    }

    pub async fn find(&self, query: &str, count: usize) -> Result<Vec<Hit>, WebError> {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > 400 {
            return Err(WebError::Address("a query is 1 to 400 characters".into()));
        }
        let count = count.clamp(1, 10);
        let address = self.address()?;
        let host = url::Url::parse(&address)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or_default();
        let failed = |message: String| WebError::Failed {
            host: host.clone(),
            message: self.clean(message),
        };
        let key = || {
            self.key.clone().filter(|key| !key.is_empty()).ok_or_else(|| {
                WebError::Address("the search service needs a key; set the variable named in `web.search_key_env`".into())
            })
        };
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .build()
            .map_err(|error| failed(error.to_string()))?;
        let asked = |pairs: &[(&str, &str)]| {
            url::Url::parse_with_params(&address, pairs)
                .map_err(|error| WebError::Address(format!("`{address}`: {error}")))
        };
        let request = match self.service {
            SearchService::Brave => client
                .get(asked(&[("q", query), ("count", &count.to_string())])?)
                .header("X-Subscription-Token", key()?),
            SearchService::Tavily => client
                .post(&address)
                .bearer_auth(key()?)
                .json(&json!({"query": query, "max_results": count})),
            SearchService::Exa => client.post(&address).header("x-api-key", key()?).json(
                &json!({"query": query, "numResults": count, "contents": {"highlights": true}}),
            ),
            SearchService::Searxng => client.get(asked(&[("q", query), ("format", "json")])?),
        };
        let response = request
            .send()
            .await
            .map_err(|error| failed(reason(&error)))?;
        if !response.status().is_success() {
            return Err(WebError::Status {
                host,
                status: response.status().as_u16(),
            });
        }
        let answer: Value = response
            .json()
            .await
            .map_err(|error| failed(reason(&error)))?;
        let list = match self.service {
            SearchService::Brave => &answer["web"]["results"],
            _ => &answer["results"],
        };
        let Some(list) = list.as_array() else {
            // Brave leaves the list out when nothing matches; the others never do.
            return if self.service == SearchService::Brave {
                Ok(Vec::new())
            } else {
                Err(failed("the answer has no results list".into()))
            };
        };
        Ok(list.iter().filter_map(hit).take(count).collect())
    }

    fn clean(&self, text: String) -> String {
        match &self.key {
            Some(key) if !key.is_empty() => text.replace(key, "[key]"),
            _ => text,
        }
    }
}

fn hit(value: &Value) -> Option<Hit> {
    let text = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| value[*name].as_str())
            .unwrap_or("")
            .to_string()
    };
    let body = match value["highlights"].as_array() {
        Some(parts) => parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ... "),
        None => text(&["description", "content", "text"]),
    };
    let url = value["url"].as_str()?.to_string();
    Some(Hit {
        title: super::text::inline(&text(&["title"])),
        url,
        text: super::text::inline(&body).chars().take(600).collect(),
        published: text(&["page_age", "publishedDate", "published_date", "age"]),
    })
}
