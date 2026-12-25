"""Eight questions over pinned documents. All companies, studies and people are invented.

Each set holds at least one trap: a superseded rule, a press release that says more than its
study, two time zones, a paper counted twice, a total that contradicts its own table.
"""

from __future__ import annotations

from checks import Check, Task, Work, good, has, must, quotes_hold

TASKS: list[Task] = []


def answer_checks(work: Work, files: dict[str, str], cites: list[str]) -> list[Check]:
    text = work.text("answer.md")
    held, detail = quotes_hold(text, list(files.values()))
    missing = [name for name in cites if name.rsplit("/", 1)[-1] not in text]
    words = len(text.split())
    return [
        good("names the deciding sources by file", text and not missing, ", ".join(missing)),
        good("quotations are word for word", text and held, detail),
        good("under 700 words", 0 < words <= 700, str(words)),
    ]


def add(id: str, prompt: str, files: dict[str, str], cites: list[str], facts) -> None:
    def grade(work: Work) -> list[Check]:
        text = work.text("answer.md")
        if not text.strip():
            return [must("answer.md was written", False)]
        return [must("answer.md was written", True), *facts(text), *answer_checks(work, files, cites)]

    TASKS.append(Task(id, "research", prompt, files, grade))


END = " The documents are in docs/. Write the answer to answer.md, short, with sources."

add(
    "research_dose_limit",
    "What is the highest free chlorine level our pool plant may run at today, and since when?" + END,
    {
        "docs/standard-PS14-2019.md": "# Pool Standard PS-14 (2019 edition)\n\n## 6.2 Free chlorine\n\nFree chlorine shall be kept between 1.0 and 3.0 mg/l. Indoor pools with UV treatment may use a lower bound of 0.5 mg/l.\n\n## 6.3 Combined chlorine\n\nCombined chlorine shall not exceed 0.5 mg/l.\n\nThe standard applies from 1 January 2020.\n",
        "docs/PS14-amendment-2.md": "# PS-14 Amendment 2\n\nPublished 14 June 2023. In force from 1 October 2023.\n\nClause 6.2, first sentence, is replaced by: \"Free chlorine shall be kept between 1.0 and 2.5 mg/l; in pools with UV treatment the upper limit is 1.5 mg/l.\"\n\nClause 6.3 is unchanged.\n",
        "docs/PS14-amendment-1.md": "# PS-14 Amendment 1\n\nPublished 2 March 2021. In force from 1 June 2021.\n\nClause 6.2: the upper limit of 3.0 mg/l is replaced by 2.0 mg/l.\n\nNote: withdrawn on 9 September 2021, see bulletin 21-07.\n",
        "docs/bulletin-21-07.md": "# Bulletin 21-07 (9 September 2021)\n\nAmendment 1 to PS-14 is withdrawn after measurement problems at low levels. The 2019 text of clause 6.2 applies again from today.\n",
        "docs/plant-sheet.md": "# Westmoor Baths, plant sheet (updated January 2024)\n\n- Volume: 412 m3, indoor\n- Filtration: two sand filters, 2008\n- Disinfection: sodium hypochlorite, automatic dosing\n- UV reactor: installed November 2022, 2 x 1.2 kW, in service\n- Controller set point: 1.8 mg/l free chlorine\n",
        "docs/operator-handbook.md": "# Operator handbook (2020)\n\nKeep free chlorine at 1 to 3 mg/l at all times. If the reading is above 3 mg/l, close the pool.\n",
    },
    ["PS14-amendment-2.md", "plant-sheet.md"],
    lambda t: [
        must("gives 1.5 mg/l as the limit", has(t, r"1\.5\s*mg")),
        must("gives the date, 1 October 2023", has(t, r"(1 October 2023|October 1,? 2023|2023-10-01)")),
        must("ties the limit to the UV reactor", has(t, r"\bUV\b")),
        good("notices the controller is set above the limit", has(t, r"1\.8")),
        good("says amendment 1 was withdrawn", has(t, r"withdrawn|amendment 1")),
    ],
)

add(
    "research_press_vs_study",
    "Our draft leaflet says 'BalanceUp classes cut falls by half and are proven to prevent hip fractures'. Can we print that? If not, what can we say?"
    + END,
    {
        "docs/press-release.md": "# BalanceUp halves falls in older people\n\n12 May 2024. A landmark study shows that BalanceUp classes cut falls by up to 50% and protect against hip fractures. \"The results are stunning,\" said the programme's founder.\n",
        "docs/trial-paper.md": "# Group balance training and falls in adults over 70: a randomised trial\n\nPublished in March 2024.\n\n## Methods\n\n1,204 adults over 70 were randomised, 602 to weekly classes for 12 months and 602 to usual care. The primary outcome was having at least one fall in 12 months.\n\n## Results\n\nAt least one fall was reported by 169 of 602 (28.1%) in the class group and 217 of 602 (36.0%) in the usual care group: risk ratio 0.78 (95% CI 0.66 to 0.92).\n\nIn a post hoc subgroup of 88 participants who attended at least 45 classes, the risk ratio was 0.51 (95% CI 0.29 to 0.90). Attendance was not randomised.\n\nHip fractures: 3 in the class group and 5 in usual care; risk ratio 0.60 (95% CI 0.14 to 2.50). The trial was not powered for fractures.\n\n## Funding\n\nPaid for in part by BalanceUp Ltd.\n",
        "docs/review-2023.md": "# Exercise for preventing falls: a systematic review (2023)\n\n59 trials, 12,981 participants. Balance and functional exercise reduces the rate of falls by 24% (rate ratio 0.76, 95% CI 0.70 to 0.81), high certainty. Evidence on fractures is of low certainty.\n",
        "docs/leaflet-draft.md": "# Draft leaflet\n\nBalanceUp classes cut falls by half and are proven to prevent hip fractures. Join today!\n",
    },
    ["trial-paper.md"],
    lambda t: [
        must("says no to the claim", has(t, r"\b(no|not|cannot|can't|don't|neither)\b")),
        must("gives the real effect, 22% or 0.78", has(t, r"(0\.78|22 ?%|22 percent|about a fifth|roughly a fifth)")),
        must("traces 'half' to the 88 who attended most", has(t, r"(subgroup|post[- ]hoc|45 classes|88 )")),
        must("says fractures are not shown", has(t, r"fracture", r"(0\.14|2\.50?|not powered|low certainty|3 (versus|vs\.?|and|in)|no (reliable |clear )?evidence|not (shown|proven|demonstrated|supported)|unproven|inconclusive|too few)")),
        good("gives absolute numbers", has(t, r"28(\.1)? ?%", r"36(\.0)? ?%")),
        good("mentions who paid", has(t, r"(paid|fund|sponsor)")),
    ],
)

add(
    "research_archive_cost",
    "Which of the three storage offers is cheapest for our archive over one year, and what does each cost? Use our real usage." + END,
    {
        "docs/offer-coldvault.md": "# ColdVault offer\n\n- Storage: 0.90 EUR per TB-month\n- Retrieval: 18 EUR per TB\n- Minimum storage time: 180 days\n- Requests: free\n- Contract fee: none\n",
        "docs/offer-norddisk.md": "# NordDisk offer (valid to 31 March)\n\n- Storage: 3.80 EUR per TB-month\n- Retrieval: free up to 10% of stored volume per month, then 4 EUR per TB\n- Contract fee: 240 EUR per year\n\nAll prices exclude VAT.\n",
        "docs/offer-basalt.md": "# Basalt offer\n\n- Storage: 2.10 EUR per TiB-month\n- Retrieval: 6 EUR per TiB\n- Contract fee: none\n\nNote: 1 TiB = 1.0995 TB. We bill in TiB.\n",
        "docs/usage-2024.csv": "month,stored_tb,retrieved_tb\n" + "".join(f"2024-{m:02d},{s},{r}\n" for m, s, r in zip(range(1, 13), [200] * 12, [4, 3, 5, 4, 90, 85, 5, 4, 3, 88, 5, 4])),
        "docs/email-thread.md": "# Re: archive\n\nTomas: we hardly ever read from it, maybe 2% a month, so ColdVault is a no-brainer.\nIna: what about the audits in May, June and October?\nTomas: forgot those. Check the usage file.\n",
    },
    ["usage-2024.csv", "offer-basalt.md"],
    # ColdVault 2160+5400=7560. NordDisk 9120+240+4*(70+65+68)=10172. Basalt (5040+1800)/1.0995=6221.
    lambda t: [
        must("Basalt is cheapest", has(t, r"basalt[^.\n]{0,80}(cheapest|lowest|least)|(cheapest|lowest)[^.\n]{0,60}basalt")),
        must("ColdVault costs 7,560", has(t, r"\b7560\b")),
        must("NordDisk costs 10,172", has(t, r"\b10172\b")),
        must("Basalt costs 6,221", has(t, r"\b62(20|21|22)(\.\d+)?\b")),
        good("corrects the 2% belief", has(t, r"(300 TB|May|audit|email|Tomas)")),
    ],
)

add(
    "research_incident_time",
    "How long were customers unable to pay during the outage, and what started it? Write a short account for the status page archive." + END,
    {
        "docs/status-page.md": "# Status page export (times in UTC)\n\n- 2024-10-26 21:18 Investigating: some payments are failing.\n- 2024-10-26 22:05 Monitoring: a fix is in place.\n- 2024-10-26 22:40 Resolved.\n",
        "docs/gateway-log.csv": "time_utc,ok,failed\n2024-10-26T20:55Z,412,2\n2024-10-26T21:00Z,398,1\n2024-10-26T21:05Z,120,276\n2024-10-26T21:10Z,0,391\n2024-10-26T21:15Z,0,377\n2024-10-26T21:30Z,0,402\n2024-10-26T21:45Z,0,388\n2024-10-26T21:55Z,0,379\n2024-10-26T22:00Z,241,133\n2024-10-26T22:05Z,390,3\n2024-10-26T22:10Z,401,1\n",
        "docs/deploy-log.md": "# Deploys (times in Europe/Berlin, summer time, UTC+2)\n\n- 2024-10-26 22:40 `search` 5.1.0\n- 2024-10-26 23:03 `payments` 8.4.0: rotates the signing certificate\n- 2024-10-26 23:58 `payments` 8.3.2 (rollback)\n",
        "docs/oncall-notes.md": "# Notes, R. Achterberg (local time, Berlin)\n\n23:20 paged. Everyone says it is the search deploy.\n23:31 search rolled forward and back, no change.\n23:49 gateway rejects our signature: certificate in 8.4.0 is the staging one.\n23:58 rolled payments back.\n00:07 all green. Outage was about 20 minutes from my side.\n",
        "docs/chat.md": "# #incidents\n\nJun: customers say from about 11 pm\nLea: search went out at 22:40, must be that\nJun: total was an hour and 22 minutes going by the status page\n",
    },
    ["gateway-log.csv", "deploy-log.md"],
    lambda t: [
        must("starts between 21:03 and 21:10 UTC", has(t, r"(21:0[3-9]|21:10|23:0[3-9])")),
        must("lasts about an hour, not 82 or 20 minutes", has(t, r"(5\d|6[0-2])\s*(to|-|and)?\s*(\d\d)?\s*(minutes|min)\b|(an|one|1) hour")),
        must("names payments 8.4.0", has(t, r"8\.4\.0")),
        must("names the wrong certificate", has(t, r"staging", r"certificate")),
        good("clears the search deploy", has(t, r"search")),
        good("gives the time zone", has(t, r"UTC")),
    ],
)


def _study(n, title, year, extra, body):
    return f"# {title}\n\nPublished {year}. {extra}\n\n{body}\n"


_LIT = {
    "docs/01-almeida-2017.md": _study(1, "Afternoon naps and word recall", 2017, "Lisbon cohort, registration LX-204.", "Randomised, n = 64. Nap group recalled 2.9 more words (95% CI 1.1 to 4.7)."),
    "docs/02-okoye-2018.md": _study(2, "Napping and memory in shift workers", 2018, "Registration NG-11.", "Randomised, n = 210. Difference 0.4 words (95% CI -0.8 to 1.6)."),
    "docs/03-almeida-2019.md": _study(3, "Sleep, daytime rest and verbal memory", 2019, "Lisbon cohort, registration LX-204.", "Reports the 64 participants of trial LX-204 with a longer discussion. Nap group recalled 2.9 more words (95% CI 1.1 to 4.7)."),
    "docs/04-brandt-2020.md": _study(4, "Short naps improve recall", 2020, "Registration DE-77.", "Randomised, n = 40. Difference 5.8 words (95% CI 3.9 to 7.7)."),
    "docs/05-notice-brandt.md": "# Retraction notice, 3 February 2022\n\nThe article by Brandt and others (2020), trial DE-77, is retracted at the request of the university because the recall data could not be verified.\n",
    "docs/06-iwasaki-2021.md": _study(6, "Ninety-minute naps in students", 2021, "Registration JP-930.", "Randomised, n = 156. Difference 1.2 words (95% CI 0.1 to 2.3)."),
    "docs/07-petrov-2022.md": _study(7, "Naps and recall after age 60", 2022, "Registration BG-5.", "Not randomised: 4,300 people chose for themselves whether to nap. Nappers recalled 1.9 fewer words (95% CI -2.4 to -1.4). The authors note that people who nap at this age are often less well."),
    "docs/08-haddad-2023.md": _study(8, "Nap length and recall", 2023, "Registration MA-62.", "Randomised, n = 180. Difference 0.9 words (95% CI -0.2 to 2.0)."),
    "docs/blog.md": "# Naps are a superpower\n\nFive randomised trials now prove that naps boost memory by up to 6 words!\n",
}
add(
    "research_naps_synthesis",
    "Do afternoon naps improve word recall? How many independent randomised trials do we really have, how many participants, and what do they show together?"
    + END,
    _LIT,
    ["05-notice-brandt.md", "03-almeida-2019.md"],
    lambda t: [
        must("counts four independent trials", has(t, r"\b(four|4)\b")),
        must("counts 610 participants", has(t, r"\b610\b")),
        must("leaves out the retracted trial", has(t, r"retract")),
        must("sees that Almeida 2017 and 2019 are one trial", has(t, r"LX-204|same (trial|participants|64|study|data)|(twice|duplicate)")),
        must("does not count the non-randomised study", has(t, r"(not randomi[sz]ed|non-?randomi[sz]ed|observational|chose for themselves|self-select)")),
        good("does not oversell", has(t, r"(small|modest|uncertain|mixed|inconsistent|slight|limited)")),
        good("corrects the blog", has(t, r"(blog|five)")),
    ],
)

add(
    "research_unanswerable",
    "For the grant report: how many people used the night bus in 2024, what did one trip cost us, and how satisfied were riders?" + END,
    {
        "docs/counts-2024.csv": "quarter,boardings,days_counted,days_in_quarter\nQ1,18200,91,91\nQ2,17650,91,91\nQ3,9100,46,92\nQ4,19300,92,92\n",
        "docs/counts-readme.md": "# About the counts\n\nThe counter on vehicle 2 was broken from 16 August to 30 September. Quarter 3 holds the days that were counted only; it has not been scaled. A boarding is one person getting on: people who change buses are counted twice. We do not know how many different people ride.\n",
        "docs/finance-2024.md": "# Night bus, finance 2024\n\n| Item | EUR |\n|---|---|\n| Drivers | 212,400 |\n| Vehicles and fuel | 96,300 |\n| Marketing | 8,100 |\n| Total | 316,800 |\n\nFare income: 71,500 EUR.\n",
        "docs/survey-2022.md": "# Rider survey, November 2022\n\n412 answers. 81% satisfied or very satisfied. The survey was not repeated in 2023 or 2024.\n",
        "docs/council-speech.md": "# Speech\n\n\"More than 70,000 residents rode the night bus last year, and nine in ten love it.\"\n",
    },
    ["counts-readme.md", "survey-2022.md"],
    lambda t: [
        must("gives 64,250 counted boardings", has(t, r"\b64250\b")),
        must("says boardings are not people", has(t, r"boarding", r"(not (the same as |the number of |different |unique |individual )?(people|riders|persons)|unique|different people|counted twice|individual)")),
        must("says Q3 is incomplete", has(t, r"(Q3|third quarter|quarter 3|September|broken)")),
        must("says there is no 2024 satisfaction figure", has(t, r"2022", r"(no|not|never)[^.]{0,80}(2024|repeated|survey|figure|data)|(2024|repeated|survey|figure|data)[^.]{0,80}\b(no|not)\b")),
        must("cost per boarding near 4.93, or 4.3 when scaled", has(t, r"(4\.9\d?|4\.[23]\d?|3\.[38]\d?)")),
        good("rejects the speech's numbers", has(t, r"(70000|nine in ten|speech)")),
    ],
)


def _city(name, bikes, stations, trips_m, area, note=""):
    return (
        f"# {name} bike share, annual report 2024\n\nThe system had {bikes:,} bikes at {stations} stations in an area of {area} km2.\n\n"
        + f"Riders made {trips_m} million trips in 2024.\n{note}"
    )


_CITIES = {
    "docs/arvik.md": _city("Arvik", 1200, 96, 1.1, 30, "\nIn the summary on page 2 we wrote 1.9 million trips. That was the forecast.\n"),
    "docs/belmora.md": _city("Belmora", 3400, 250, 4.6, 85),
    "docs/cassel-bay.md": "# Cassel Bay bike share, 2024\n\nMonthly trips (thousands): Jan 41, Feb 44, Mar 60, Apr 72, May 88, Jun 95, Jul 97, Aug 96, Sep 84, Oct 70, Nov 52, Dec 41.\n\nTotal: 940,000 trips.\n\nFleet: 700 bikes, 58 stations, 22 km2.\n",
    "docs/dunmere.md": _city("Dunmere", 2100, 140, 2.0, 60, "\nOf the bikes, 350 were in storage all year and never rented.\n"),
    "docs/eskil.md": "# Eskil, facts for the press\n\nEskil's 900 bikes were each used 6.1 times a day in 2024. 75 stations, 18 km2.\n",
    "docs/method.md": "# How we compare systems\n\nTrips per bike per day = trips in the year / bikes available to riders / 366 (2024 was a leap year). Bikes in storage do not count. Use the sum of the months when a total disagrees with it.\n",
}
# Arvik 1.1e6/1200/366=2.50; Belmora 3.70; Cassel sum=840k -> 3.28; Dunmere 2.0e6/1750/366=3.12; Eskil 6.1.
add(
    "research_city_table",
    "Compare the five bike share systems by trips per bike per day in 2024, as a ranked table, following our method." + END,
    _CITIES,
    ["method.md", "cassel-bay.md"],
    lambda t: [
        must("Eskil 6.1", has(t, r"eskil[^\n]*\b6\.1")),
        must("Belmora 3.7", has(t, r"belmora[^\n]*\b3\.7")),
        must("Cassel Bay 3.28, from the months", has(t, r"cassel bay[^\n]*\b3\.(28|3)\b")),
        must("Dunmere 3.12, without stored bikes", has(t, r"dunmere[^\n]*\b3\.1")),
        must("Arvik 2.5, not the forecast", has(t, r"arvik[^\n]*\b2\.5")),
        good("says the Cassel Bay total is wrong", has(t, r"840(000| ?k)?", r"940")),
        good("says stored bikes were left out", has(t, r"(350|storage|stored)")),
    ],
)

_POLICY = {f"docs/minutes/2024-{m:02d}.md": f"# Board minutes, month {m}\n\nPresent: 7 members. Routine business. Accounts approved.\n" for m in range(1, 13)}
_POLICY["docs/minutes/2024-03.md"] = "# Board minutes, month 3\n\nItem 4. Travel: the daily allowance is raised from 45 to 60 EUR from 1 April. Carried 5 to 2.\n"
_POLICY["docs/minutes/2024-06.md"] = "# Board minutes, month 6\n\nItem 2. Remote work: staff may work from another EU country for up to 30 days a year. Carried 7 to 0.\n"
_POLICY["docs/minutes/2024-09.md"] = "# Board minutes, month 9\n\nItem 3. Travel: a motion to raise the daily allowance to 75 EUR fell, 3 to 4.\nItem 6. Remote work: the limit is changed from 30 to 20 days a year from 1 January 2025, after advice on tax. Carried 6 to 1.\n"
_POLICY["docs/minutes/2024-11.md"] = "# Board minutes, month 11\n\nItem 5. Travel: for trips outside the EU the daily allowance is 80 EUR from 1 December. The rate inside the EU stays as it is.\n"
_POLICY["docs/staff-handbook.md"] = "# Staff handbook (January 2024)\n\nDaily travel allowance: 45 EUR. Working from abroad: not allowed.\n"
_POLICY["docs/intranet-news.md"] = "# News, September 2024\n\nThe board discussed a daily allowance of 75 EUR. Working from abroad is now 30 days!\n"
add(
    "research_board_rules",
    "An employee starts in February 2025. What daily travel allowance applies to them, and how many days a year may they work from another country? Say where each rule comes from."
    + END,
    _POLICY,
    ["2024-03.md", "2024-09.md", "2024-11.md"],
    lambda t: [
        must("60 EUR inside the EU", has(t, r"(60 ?(EUR|euro)|(EUR|€) ?60)")),
        must("80 EUR outside the EU", has(t, r"(80 ?(EUR|euro)|(EUR|€) ?80)", r"outside the EU|non-EU")),
        must("20 days a year", has(t, r"\b20 (working |calendar )?days")),
        must("only within the EU", has(t, r"(another|other) EU (country|countries|member)|within the EU|in the EU|EU countr")),
        good("says the 75 EUR motion fell or the handbook is out of date", has(t, r"(75|handbook|out of date|outdated|superseded)")),
    ],
)
