use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as IoWrite;

use time::Time;

//description of employee types. managers have hours priority (and there must be at least one per shift (preferably two)),
//while under-sixteens cannot work past 9pm.
#[derive(Debug)]
enum EmployeeKind {
    Manager,
    UnderSixteen,
    Typical
}


//a predetermined shift, e.g. "O-4pm" or "10:30am-4:30pm", as listed in data/shifts.txt - these
//are almost always what an employee actually works, rather than their full stated availability.
#[derive(Debug, Clone)]
struct Shift {
    label: String,
    start: Time,
    end: Time,
    block: Block,
}

//the store's opening and closing times.
fn open() -> Time {
    Time::from_hms(8, 30, 0).unwrap()
}
fn close() -> Time {
    Time::from_hms(22, 0, 0).unwrap()
}

//which of the three staffing blocks a shift counts against, tagged explicitly on each line of
//data/shifts.txt rather than inferred from its times - AM and PM shifts don't need to touch the
//literal open/close instant (e.g. "9am-3:15pm" is still AM), and only the specific shift(s) the
//business actually calls a bridge shift (e.g. "11:30am-7:30pm") should land in MID. a MID shift
//never counts toward the AM or PM headcount even if the person working it is a manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    Am,
    Mid,
    Pm,
}

impl Block {
    fn label(&self) -> &'static str {
        match self {
            Block::Am => "AM",
            Block::Mid => "MID",
            Block::Pm => "PM",
        }
    }
}

impl Shift {
    //returns the amount of hours that a shift is.
    fn hrs(&self) -> f64 {
        (self.end - self.start).as_seconds_f64() / 3600.0
    }

    //whether this shift's hours fall entirely inside an employee's availability window for a day.
    fn fits_within(&self, avail: (Time, Time)) -> bool {
        avail.0 <= self.start && self.end <= avail.1
    }
}

//reads data/shifts.txt: one shift per line followed by its block, e.g. "O-4pm AM",
//"11:30am-7:30pm MID", "4pm-C PM". blank lines are ignored. line order is a preference order -
//when an employee's availability fits more than one shift for a block, the one listed first in
//this file wins.
fn read_shifts(path: &str) -> Vec<Shift> {
    let text = std::fs::read_to_string(path).expect("failed to read shifts.txt");
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(|line| {
            let mut parts = line.split_whitespace();
            let range = parts.next().expect("missing shift time");
            let block = match parts.next() {
                Some("AM") => Block::Am,
                Some("MID") => Block::Mid,
                Some("PM") => Block::Pm,
                Some(other) => panic!("unknown block '{other}' on shift line: {line}"),
                None => panic!("missing AM/MID/PM tag on shift line: {line}"),
            };
            let (start, end) = parse_availability(range);
            Shift { label: range.to_string(), start, end, block }
        })
        .collect()
}

//a physical station an employee can be posted to during a shift. DriveThruPrep is never stored
//directly - an employee who can close Middle is considered able to close it too - so it never
//appears in TRACKED_STATIONS or an employee's parsed station block, only in the PM requirement
//list and station-capability checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Station {
    Front,
    Middle,
    DriveThru,
    KitchenTable,
    KitchenDishes,
    DriveThruPrep,
    // not a real post - a scheduled employee left over once every required station is covered.
    // never capability-gated (see station_capable) and never stored in an employee's station
    // block, so it's excluded from TRACKED_STATIONS the same way DriveThruPrep is.
    Float,
}

impl Station {
    fn label(&self) -> &'static str {
        match self {
            Station::Front => "Front",
            Station::Middle => "Middle",
            Station::DriveThru => "Drive-Thru",
            Station::KitchenTable => "Kitchen-Table",
            Station::KitchenDishes => "Kitchen-Dishes",
            Station::DriveThruPrep => "Drive-Thru Prep",
            Station::Float => "Float",
        }
    }

    fn short(&self) -> &'static str {
        match self {
            Station::Front => "F",
            Station::Middle => "M",
            Station::DriveThru => "DT",
            Station::KitchenTable => "KT-T",
            Station::KitchenDishes => "KT-D",
            Station::DriveThruPrep => "DTP",
            Station::Float => "FLT",
        }
    }
}

//the 5 stations employees.txt actually records capability for, in a fixed order used to index
//into Employee::stations.
const TRACKED_STATIONS: [Station; 5] =
    [Station::Front, Station::Middle, Station::DriveThru, Station::KitchenTable, Station::KitchenDishes];

fn station_index(s: Station) -> usize {
    TRACKED_STATIONS.iter().position(|&t| t == s).expect("DriveThruPrep has no stored slot - it's derived from Middle")
}

fn station_from_label(label: &str) -> Option<Station> {
    match label {
        "F" => Some(Station::Front),
        "M" => Some(Station::Middle),
        "DT" => Some(Station::DriveThru),
        "KT-T" => Some(Station::KitchenTable),
        "KT-D" => Some(Station::KitchenDishes),
        _ => None,
    }
}

//whether an employee can open or close a given station. an employee's stated capability at each
//of the 5 tracked stations, independently for opening and closing that station.
#[derive(Debug, Clone, Copy, Default)]
struct StationSkill {
    can_open: bool,
    can_close: bool,
}

//parses a station capability block like "F(O, C) M(O, C) DT(O, C) KT-T(O, C) KT-D()" - each
//station label is followed by a parenthesized list containing "O" (can open), "C" (can close),
//both, or neither (can't work that station at all). whitespace inside the parens doesn't matter.
fn parse_station_block(text: &str) -> [StationSkill; 5] {
    let mut stations = [StationSkill::default(); 5];
    for chunk in text.split(')') {
        let Some((label, inner)) = chunk.split_once('(') else { continue };
        if let Some(station) = station_from_label(label.trim()) {
            stations[station_index(station)] = StationSkill { can_open: inner.contains('O'), can_close: inner.contains('C') };
        }
    }
    stations
}

//re-renders a parsed station block back into "F(O, C) M(O) ..." text, the inverse of
//parse_station_block.
fn fmt_station_block(stations: &[StationSkill; 5]) -> String {
    TRACKED_STATIONS
        .iter()
        .map(|&s| {
            let skill = stations[station_index(s)];
            let inner = match (skill.can_open, skill.can_close) {
                (true, true) => "O, C",
                (true, false) => "O",
                (false, true) => "C",
                (false, false) => "",
            };
            format!("{}({inner})", s.short())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug)]
struct Employee {
    name: String,
    kind: EmployeeKind,
    // how many shifts (days worked, regardless of shift length) this employee should get in a
    // week. defaults to 0 (no tag = no target, scheduled only to fill leftover slots) for anyone
    // without a {DAYS: n} tag.
    target_shifts: usize,
    availability: [(Time, Time); 7], // indexed by day, Monday = 0 (see DAY_NAMES)
    stations: [StationSkill; 5],
}

impl Employee {
    //whether this employee can open the given station (DriveThruPrep has no "open" concept - it's
    //only ever needed as a PM/close station).
    fn can_open(&self, station: Station) -> bool {
        match station {
            Station::DriveThruPrep => false,
            _ => self.stations[station_index(station)].can_open,
        }
    }

    //whether this employee can close the given station. DriveThruPrep is derived: anyone who can
    //close Middle can close DriveThruPrep too.
    fn can_close(&self, station: Station) -> bool {
        match station {
            Station::DriveThruPrep => self.stations[station_index(Station::Middle)].can_close,
            _ => self.stations[station_index(station)].can_close,
        }
    }
}

//parses the trailing "{tag} {tag} ..." portion of an employees.txt line into a kind, weekly
//shift target, and station capabilities - shared by initial file parsing and the edit wizard so
//both stay in sync. the station block is any tag containing '(' - the only kind of tag that does.
fn parse_tags(tags: &str) -> (EmployeeKind, usize, [StationSkill; 5]) {
    let mut kind = EmployeeKind::Typical;
    let mut target_shifts = 0;
    let mut stations = [StationSkill::default(); 5];
    for tag in tags.split('{').skip(1) {
        let tag = tag.trim().trim_end_matches('}').trim();
        if tag.eq_ignore_ascii_case("manager") {
            kind = EmployeeKind::Manager;
        } else if tag.eq_ignore_ascii_case("under 16") {
            kind = EmployeeKind::UnderSixteen;
        } else if let Some(n) = tag.strip_prefix("DAYS:") {
            target_shifts = n.trim().parse().expect("invalid DAYS count");
        } else if tag.contains('(') {
            stations = parse_station_block(tag);
        }
    }
    (kind, target_shifts, stations)
}

impl Employee {
    //reads an employee and info from a line like in employees.txt, e.g.:
    //MARLYN | O-4pm | O-4pm | O-4pm | O-4pm | O-4pm | O-4pm | O-4pm | {Manager} {DAYS: 5} { KT-T(O) KT-D(O) }
    //where DAYS is a target number of shifts per week (not hours), and the last {...} is a
    //station capability block (see parse_station_block) - it's optional, defaulting to "can't
    //work any station" when absent.
    pub fn read_from_line(str: &str) -> Employee {
        let parts: Vec<&str> = str.split('|').map(|s| s.trim()).collect();
        let &[name, mon, tue, wed, thu, fri, sat, sun, tags] = parts.as_slice() else {
            panic!("malformed employee line: {str}");
        };

        let availability = [mon, tue, wed, thu, fri, sat, sun].map(parse_availability);

        let (kind, target_shifts, stations) = parse_tags(tags);

        Employee { name: name.to_string(), kind, target_shifts, availability, stations }
    }

    //serializes back to the same pipe-delimited line format read_from_line expects, so the edit
    //wizard can rewrite data/employees.txt after a change.
    fn to_line(&self) -> String {
        let day_strs: Vec<String> = self.availability.iter().map(|&(s, e)| fmt_availability(s, e)).collect();
        format!("{} | {} | {}", self.name, day_strs.join(" | "), employee_tags_str(self))
    }
}

//re-renders an employee's kind/target-shifts/stations as the same tag text the file format uses,
//for both serialization and showing the wizard's "currently:" hint.
fn employee_tags_str(e: &Employee) -> String {
    let mut tags = Vec::new();
    match e.kind {
        EmployeeKind::Manager => tags.push("{Manager}".to_string()),
        EmployeeKind::UnderSixteen => tags.push("{Under 16}".to_string()),
        EmployeeKind::Typical => {}
    }
    tags.push(format!("{{DAYS: {}}}", e.target_shifts));
    tags.push(format!("{{ {} }}", fmt_station_block(&e.stations)));
    tags.join(" ")
}

//parses a single day's availability field, e.g. "O-4pm", "1130am-730pm", or "X" for unavailable
//(represented as a zero-length range at midnight).
fn parse_availability(field: &str) -> (Time, Time) {
    if field.eq_ignore_ascii_case("x") {
        return (Time::MIDNIGHT, Time::MIDNIGHT);
    }
    let (start, end) = field.split_once('-').expect("shift must be START-END");
    (parse_clock(start), parse_clock(end))
}

//parses a single clock token, e.g. "O", "C", "4pm", "1130am", "3:15pm", "10:30am", or a bare
//number with no am/pm suffix (e.g. the "9" in "4pm-9") - a shift only ever ends bare like that in
//the afternoon/evening, so it's taken as PM.
fn parse_clock(token: &str) -> Time {
    match token {
        "O" => open(),
        "C" => close(),
        _ => {
            let lower = token.to_lowercase();
            let (digits, is_pm) = if let Some(d) = lower.strip_suffix("pm") {
                (d, true)
            } else if let Some(d) = lower.strip_suffix("am") {
                (d, false)
            } else if lower.bytes().all(|b| b.is_ascii_digit() || b == b':') {
                (lower.as_str(), true)
            } else {
                panic!("shift time must end in am/pm: {token}");
            };
            let (mut hour, minute): (u8, u8) = if let Some((h, m)) = digits.split_once(':') {
                (h.parse().expect("invalid hour"), m.parse().expect("invalid minute"))
            } else {
                match digits.len() {
                    1 | 2 => (digits.parse().expect("invalid hour"), 0),
                    3 => (digits[..1].parse().unwrap(), digits[1..].parse().unwrap()),
                    4 => (digits[..2].parse().unwrap(), digits[2..].parse().unwrap()),
                    _ => panic!("invalid time token: {token}"),
                }
            };
            if is_pm && hour != 12 {
                hour += 12;
            } else if !is_pm && hour == 12 {
                hour = 0;
            }
            Time::from_hms(hour, minute, 0).expect("invalid time")
        }
    }
}

//a Time's hour on a 12-hour clock (e.g. 0 and 12 both become 12).
fn hour12(t: Time) -> u8 {
    match t.hour() % 12 {
        0 => 12,
        h => h,
    }
}

//formats a Time back into a compact token like "O", "C", "4pm", or "3:15pm" - the inverse of
//parse_clock, used to write availability back out to employees.txt.
fn fmt_clock_compact(t: Time) -> String {
    if t == open() {
        return "O".to_string();
    }
    if t == close() {
        return "C".to_string();
    }
    let period = if t.hour() < 12 { "am" } else { "pm" };
    if t.minute() == 0 {
        format!("{}{period}", hour12(t))
    } else {
        format!("{}:{:02}{period}", hour12(t), t.minute())
    }
}

//formats an availability window back into a field like "O-4pm" or "X" - the inverse of
//parse_availability.
fn fmt_availability(start: Time, end: Time) -> String {
    if start == end {
        return "X".to_string();
    }
    format!("{}-{}", fmt_clock_compact(start), fmt_clock_compact(end))
}

//how many managers and non-manager employees a single AM or PM block needs.
#[derive(Debug, Clone, Copy)]
struct Requirement {
    managers: usize,
    employees: usize,
}

impl Requirement {
    //parses a field like "2 3" (managers, then employees) from requirements.txt.
    fn parse(field: &str) -> Requirement {
        let mut nums = field.split_whitespace();
        let managers = nums
            .next()
            .unwrap_or_else(|| panic!("missing manager count in '{field}'"))
            .parse()
            .unwrap_or_else(|_| panic!("invalid manager count in '{field}'"));
        let employees = nums
            .next()
            .unwrap_or_else(|| panic!("missing employee count in '{field}'"))
            .parse()
            .unwrap_or_else(|_| panic!("invalid employee count in '{field}'"));
        Requirement { managers, employees }
    }
}

//how many people the MID block and AM/PM blocks need. MID is just a headcount: whoever works it,
//manager or not, only counts toward MID - never toward the AM/PM manager or employee counts,
//since they aren't there at open or close.
#[derive(Debug, Clone, Copy)]
struct DayRequirements {
    am: Requirement,
    mid: usize,
    pm: Requirement,
}

//parses a single count, e.g. "1", from the MID row of requirements.txt.
fn parse_count(field: &str) -> usize {
    field
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("invalid MID count '{field}'"))
}

//parses one row's 7 day-cells with the given per-cell parser.
fn parse_week_row<T>(cells: &[&str], parse: impl Fn(&str) -> T, label: &str) -> [T; 7] {
    let values: Vec<T> = cells.iter().map(|s| parse(s)).collect();
    values
        .try_into()
        .unwrap_or_else(|v: Vec<T>| panic!("expected 7 days of {label} requirements, found {}", v.len()))
}

//reads requirements.txt, e.g.:
//     | MON | TUE | WED | THU | FRI | SAT | SUN |
//AM   | 2 3 | 2 3 | 2 3 | 2 3 | 2 3 | 2 4 | 2 4 |
//MID  |  1  |  1  |  1  |  1  |  1  |  1  |  1  |
//PM   | 2 4 | 2 4 | 2 4 | 2 4 | 2 4 | 2 5 | 2 5 |
//where each AM/PM cell is "<managers> <employees>" and each MID cell is a single headcount -
//AM/PM are who must be there at open/close specifically, MID is everyone bridging the gap.
fn read_requirements(path: &str) -> [DayRequirements; 7] {
    let text = std::fs::read_to_string(path).expect("failed to read requirements.txt");

    let mut am: Option<[Requirement; 7]> = None;
    let mut mid: Option<[usize; 7]> = None;
    let mut pm: Option<[Requirement; 7]> = None;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split('|').map(|s| s.trim());
        let label = fields.next().unwrap_or("").to_uppercase();
        let cells: Vec<&str> = fields.filter(|s| !s.is_empty()).collect();

        match label.as_str() {
            "AM" => am = Some(parse_week_row(&cells, Requirement::parse, "AM")),
            "MID" => mid = Some(parse_week_row(&cells, parse_count, "MID")),
            "PM" => pm = Some(parse_week_row(&cells, Requirement::parse, "PM")),
            _ => continue,
        }
    }

    let am = am.expect("missing AM row in requirements.txt");
    let mid = mid.expect("missing MID row in requirements.txt");
    let pm = pm.expect("missing PM row in requirements.txt");

    std::array::from_fn(|i| DayRequirements { am: am[i], mid: mid[i], pm: pm[i] })
}

//writes requirements.txt back out in the same column format read_requirements expects.
fn write_requirements(path: &str, req: &[DayRequirements; 7]) {
    let mut out = String::new();
    writeln!(out, "     | MON | TUE | WED | THU | FRI | SAT | SUN |").unwrap();
    write!(out, "AM   |").unwrap();
    for d in req {
        write!(out, " {} {} |", d.am.managers, d.am.employees).unwrap();
    }
    writeln!(out).unwrap();
    write!(out, "MID  |").unwrap();
    for d in req {
        write!(out, "  {}  |", d.mid).unwrap();
    }
    writeln!(out).unwrap();
    write!(out, "PM   |").unwrap();
    for d in req {
        write!(out, " {} {} |", d.pm.managers, d.pm.employees).unwrap();
    }
    writeln!(out).unwrap();
    std::fs::write(path, out).expect("failed to write requirements.txt");
}

//a one-off request to treat an employee as unavailable on a given day, layered on top of (but not
//replacing) their normal availability in employees.txt. lives in data/timeoff.txt as
//"NAME | Day" lines, managed through the time-off menu.
struct TimeOff {
    name: String,
    day: usize, // 0 = Monday .. 6 = Sunday
}

//a shift forced onto the schedule for a specific employee/day, bypassing that employee's
//availability, their weekly shift target, and the day's AM/MID/PM requirement counts entirely.
//lives in data/anchors.txt as "NAME | Day | RANGE" lines, where RANGE matches a shift label in
//data/shifts.txt, managed through the anchor-shift menu.
struct Anchor {
    name: String,
    day: usize,
    shift: Shift,
}

const DAY_NAMES: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

//matches a day name or unambiguous prefix (e.g. "mon", "Monday") to its 0-6 index.
fn day_index(s: &str) -> Option<usize> {
    let s = s.trim().to_lowercase();
    if s.is_empty() {
        return None;
    }
    DAY_NAMES.iter().position(|n| n.to_lowercase() == s || n.to_lowercase().starts_with(&s))
}

fn read_time_off(path: &str) -> Vec<TimeOff> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(|line| {
            let mut parts = line.split('|').map(|s| s.trim());
            let name = parts.next().expect("missing name in timeoff.txt").to_string();
            let day_str = parts.next().expect("missing day in timeoff.txt");
            let day = day_index(day_str).unwrap_or_else(|| panic!("invalid day '{day_str}' in timeoff.txt"));
            TimeOff { name, day }
        })
        .collect()
}

fn write_time_off(path: &str, entries: &[TimeOff]) {
    let mut out = String::new();
    for t in entries {
        writeln!(out, "{} | {}", t.name, DAY_NAMES[t.day]).unwrap();
    }
    std::fs::write(path, out).expect("failed to write timeoff.txt");
}

fn read_anchors(path: &str, shift_types: &[Shift]) -> Vec<Anchor> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    text.lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(|line| {
            let mut parts = line.split('|').map(|s| s.trim());
            let name = parts.next().expect("missing name in anchors.txt").to_string();
            let day_str = parts.next().expect("missing day in anchors.txt");
            let day = day_index(day_str).unwrap_or_else(|| panic!("invalid day '{day_str}' in anchors.txt"));
            let range = parts.next().expect("missing shift range in anchors.txt");
            let shift = shift_types
                .iter()
                .find(|s| s.label == range)
                .unwrap_or_else(|| panic!("anchor shift '{range}' not found in data/shifts.txt"))
                .clone();
            Anchor { name, day, shift }
        })
        .collect()
}

fn write_anchors(path: &str, entries: &[Anchor]) {
    let mut out = String::new();
    for a in entries {
        writeln!(out, "{} | {} | {}", a.name, DAY_NAMES[a.day], a.shift.label).unwrap();
    }
    std::fs::write(path, out).expect("failed to write anchors.txt");
}

//under-sixteens can't work a shift that runs past this.
fn under_sixteen_cutoff() -> Time {
    Time::from_hms(21, 0, 0).unwrap()
}

//an employee actually placed on the schedule for one day. `station` starts as None and is filled
//in afterward by assign_day_stations - it stays None for MID (stations aren't tracked for MID)
//and for anyone the station pass couldn't place (best-effort, see assign_day_stations).
struct Assigned<'e> {
    employee: &'e Employee,
    shift: Shift,
    station: Option<Station>,
}

//an employee who is available on a given day, before they've been picked (or not) for that day's
//AM/MID/PM requirements.
struct Candidate<'e> {
    idx: usize,
    employee: &'e Employee,
    shift: Shift,
}

fn is_manager(c: &Candidate) -> bool {
    matches!(c.employee.kind, EmployeeKind::Manager)
}

//lower sorts first: whoever is furthest below their own weekly shift target goes first. shift
//count drives priority, not hours - a short shift and a long shift are worth the same toward
//someone's weekly goal. reaching the target is a hard cap enforced separately in `pick_more`, not
//here - this only orders whoever's still eligible.
fn priority_key(employee: &Employee, shifts_so_far: usize) -> i64 {
    shifts_so_far as i64 - employee.target_shifts as i64
}

//`want_manager` of None means either kind counts (used for MID, which doesn't distinguish).
fn count_scheduled(candidates: &[Candidate], scheduled: &[usize], block: Block, want_manager: Option<bool>) -> usize {
    scheduled
        .iter()
        .filter(|&&i| candidates[i].shift.block == block && want_manager.is_none_or(|wm| is_manager(&candidates[i]) == wm))
        .count()
}

//the single best not-yet-scheduled, not-yet-capped-out candidate for this day's `block`/
//`want_manager` slot, or None if nobody's left who qualifies. an employee who has already reached
//their weekly shift target is never picked (hard cap - under target is fine, over target is not).
fn best_candidate(candidates: &[Candidate], scheduled: &[usize], shifts: &[usize], block: Block, want_manager: Option<bool>) -> Option<usize> {
    candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.shift.block == block
                && want_manager.is_none_or(|wm| is_manager(c) == wm)
                && shifts[c.idx] < c.employee.target_shifts
                && !scheduled.iter().any(|&si| candidates[si].idx == c.idx)
        })
        .min_by_key(|(_, c)| priority_key(c.employee, shifts[c.idx]))
        .map(|(i, _)| i)
}

//builds the candidate pool for one day: one row per employee per block their availability can
//reach - the first predetermined shift fitting that block, in the order shifts.txt lists them.
//that order is a preference list, not just a menu: put the shifts you actually want used first
//(e.g. "O-4pm" before "O-4:30pm") so a wide-open employee ("O-C") gets a normal shift instead of
//whichever fitting shift happens to run longest. someone available for exactly one shift (the
//common case) only gets one row; someone available all day gets an AM row, a MID row, and a PM
//row, so they can be pulled into whichever block actually needs them instead of always defaulting
//to a single block (which was always MID, starving AM/PM of people who were perfectly able to
//open or close).
fn build_day_candidates<'e>(
    employees: &'e [Employee],
    shift_types: &[Shift],
    day_avail: impl Fn(&Employee) -> (Time, Time),
    warnings: &mut Vec<String>,
    day_name: &str,
) -> Vec<Candidate<'e>> {
    let late_cutoff = under_sixteen_cutoff();

    employees
        .iter()
        .enumerate()
        .flat_map(|(idx, employee)| {
            let avail = day_avail(employee);
            if avail.0 == avail.1 {
                return Vec::new(); // "X" - unavailable
            }
            let under_sixteen = matches!(employee.kind, EmployeeKind::UnderSixteen);
            let rows: Vec<Candidate<'e>> = [Block::Am, Block::Mid, Block::Pm]
                .into_iter()
                .filter_map(|block| {
                    let fits = |s: &&Shift| s.block == block && (!under_sixteen || s.end <= late_cutoff);
                    // an availability window that matches a shift exactly always wins, no matter
                    // where that shift falls in the preference order - only a genuinely open
                    // window (more than one shift fits with room to spare) falls back to
                    // shifts.txt's listed order to pick a default.
                    let shift = shift_types
                        .iter()
                        .filter(fits)
                        .find(|s| s.start == avail.0 && s.end == avail.1)
                        .or_else(|| shift_types.iter().filter(fits).find(|s| s.fits_within(avail)))?
                        .clone();
                    Some(Candidate { idx, employee, shift })
                })
                .collect();
            if rows.is_empty() {
                warnings.push(format!(
                    "{} is available on {day_name} ({} - {}) but no predetermined shift fits{} - not scheduled",
                    employee.name,
                    fmt_time(avail.0),
                    fmt_time(avail.1),
                    if under_sixteen { " within the under-16 9pm cutoff" } else { "" }
                ));
            }
            rows
        })
        .collect()
}

//how many people a (block, want_manager) slot needs on a given day.
fn pool_requirement(req: DayRequirements, block: Block, want_manager: Option<bool>) -> usize {
    match (block, want_manager) {
        (Block::Am, Some(true)) => req.am.managers,
        (Block::Am, Some(false)) => req.am.employees,
        (Block::Pm, Some(true)) => req.pm.managers,
        (Block::Pm, Some(false)) => req.pm.employees,
        (Block::Mid, None) => req.mid,
        _ => unreachable!("no such staffing pool"),
    }
}

//the mutable state built up while filling the schedule: who's been picked for each day and what
//station (if any) they'll cover, plus the running hours/shift-count tally (indexed by employee)
//that drives weekly-target fairness.
#[derive(Default)]
struct Fill {
    scheduled: [Vec<usize>; 7],
    stations: [HashMap<usize, Station>; 7],
    hours: Vec<f64>,
    shifts: Vec<usize>,
}

impl Fill {
    fn new(n_employees: usize) -> Fill {
        Fill { hours: vec![0.0; n_employees], shifts: vec![0; n_employees], ..Default::default() }
    }
}

//fills one (block, want_manager) slot type across all 7 days in round-robin turns, one pick per
//day per round, instead of exhausting the week's supply of eligible people on the earliest days.
//the day that goes first rotates every round, so if there isn't enough supply to fully staff the
//week, the shortfall lands as one or two people missing on a handful of days rather than several
//people missing on whichever day happens to run out of candidates last.
fn fill_pool_round_robin(candidates: &[Vec<Candidate>; 7], fill: &mut Fill, day_reqs: &[DayRequirements; 7], block: Block, want_manager: Option<bool>) {
    let needs = day_reqs.map(|req| pool_requirement(req, block, want_manager));
    let max_need = needs.into_iter().max().unwrap_or(0);

    for round in 0..max_need {
        for offset in 0..7 {
            let day = (round + offset) % 7;
            if count_scheduled(&candidates[day], &fill.scheduled[day], block, want_manager) >= needs[day] {
                continue;
            }
            if let Some(pick) = best_candidate(&candidates[day], &fill.scheduled[day], &fill.shifts, block, want_manager) {
                let c = &candidates[day][pick];
                fill.hours[c.idx] += c.shift.hrs();
                fill.shifts[c.idx] += 1;
                fill.scheduled[day].push(pick);
            }
        }
    }
}

//fills one required station across all 7 days - this is what makes station coverage drive who
//gets scheduled, rather than being a best-effort label applied after headcount is already
//decided. for each day (round-robining which day goes first, same spread-the-shortfall reasoning
//as fill_pool_round_robin), it first looks for someone already scheduled that block without a
//station yet - an anchor, most of the time - preferring an employee over a manager, then whoever
//starts earliest; if nobody already scheduled can cover it, it recruits the best not-yet-capped-
//out capable candidate, again preferring an employee over a manager and otherwise using the same
//weekly-target fairness rule best_candidate uses everywhere else. employees are chosen to work a
//station before managers are.
fn fill_station_slot(candidates: &[Vec<Candidate>; 7], fill: &mut Fill, block: Block, station: Station, rotation: usize) {
    for offset in 0..7 {
        let day = (rotation + offset) % 7;
        let cands = &candidates[day];
        let capable = |c: &Candidate| c.shift.block == block && station_capable(c.employee, station, block);
        let is_manager = |c: &Candidate| matches!(c.employee.kind, EmployeeKind::Manager);

        let reuse = fill.scheduled[day]
            .iter()
            .copied()
            .filter(|i| !fill.stations[day].contains_key(i) && capable(&cands[*i]))
            .min_by_key(|&i| (is_manager(&cands[i]), cands[i].shift.start));

        let i = match reuse {
            Some(i) => i,
            None => {
                let found = cands
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| {
                        capable(c)
                            && fill.shifts[c.idx] < c.employee.target_shifts
                            && !fill.scheduled[day].iter().any(|&si| cands[si].idx == c.idx)
                    })
                    .min_by_key(|(_, c)| (is_manager(c), priority_key(c.employee, fill.shifts[c.idx])));
                let Some((i, c)) = found else { continue };
                fill.hours[c.idx] += c.shift.hrs();
                fill.shifts[c.idx] += 1;
                fill.scheduled[day].push(i);
                i
            }
        };

        fill.stations[day].insert(i, station);
    }
}

struct DaySchedule<'e> {
    name: &'static str,
    req: DayRequirements,
    assigned: Vec<Assigned<'e>>,
}

//whether an employee can cover a station for a given block - open capability for AM, close
//capability for PM (DriveThruPrep's close capability is derived from Middle, see Employee::can_close).
fn station_capable(employee: &Employee, station: Station, block: Block) -> bool {
    match block {
        Block::Am => employee.can_open(station),
        Block::Pm => employee.can_close(station),
        Block::Mid => false,
    }
}

//a required station for a block. `optional` ones (PM's DriveThruPrep) are still filled the same
//way as everyone else - they just don't raise a warning when nobody's available to cover them.
struct RequiredSlot {
    station: Station,
    optional: bool,
}

const fn required(station: Station) -> RequiredSlot {
    RequiredSlot { station, optional: false }
}
const fn optional(station: Station) -> RequiredSlot {
    RequiredSlot { station, optional: true }
}

//AM needs one open-capable person on each of Front, Middle, Drive-Thru, and Kitchen-Table.
const AM_REQUIRED: [RequiredSlot; 4] =
    [required(Station::Front), required(Station::Middle), required(Station::DriveThru), required(Station::KitchenTable)];

//PM needs one close-capable person on each of Front, Middle, Drive-Thru, Kitchen-Table, and
//Kitchen-Dishes, plus Drive-Thru Prep if anyone's available to cover it.
const PM_REQUIRED: [RequiredSlot; 6] = [
    required(Station::Front),
    required(Station::Middle),
    required(Station::DriveThru),
    required(Station::KitchenTable),
    required(Station::KitchenDishes),
    optional(Station::DriveThruPrep),
];

//by the time this runs, who's scheduled AM/PM was already picked station-by-station in
//build_schedule (see fill_station_slot), so required stations are covered unless nobody eligible
//existed at all - this just reports any non-optional slot that still came up empty, and marks
//everyone else scheduled that block (employees only - managers are there to supervise, not float)
//as floating: available to help wherever needed, once every required station is covered.
fn finalize_day_stations(day: &mut DaySchedule, warnings: &mut Vec<String>) {
    for block in [Block::Am, Block::Pm] {
        let required: &[RequiredSlot] = if block == Block::Am { &AM_REQUIRED } else { &PM_REQUIRED };
        for slot in required {
            let covered = day.assigned.iter().any(|a| a.shift.block == block && a.station == Some(slot.station));
            if !covered && !slot.optional {
                warnings.push(format!("{} {}: no one scheduled can cover {}", day.name, block.label(), slot.station.label()));
            }
        }

        for a in day.assigned.iter_mut() {
            if a.shift.block == block && a.station.is_none() && !matches!(a.employee.kind, EmployeeKind::Manager) {
                a.station = Some(Station::Float);
            }
        }
    }
}

//the required station slots for a block, alongside whether each one ended up covered - used to
//render a quick per-day "stations: F+ M+ DT- ..." summary.
fn station_coverage(day: &DaySchedule, block: Block) -> Vec<(&'static str, bool)> {
    let required: &[RequiredSlot] = if block == Block::Am { &AM_REQUIRED } else { &PM_REQUIRED };
    required
        .iter()
        .map(|slot| {
            let covered = day.assigned.iter().any(|a| a.shift.block == block && a.station == Some(slot.station));
            (slot.station.short(), covered)
        })
        .collect()
}

//builds the full week's schedule, and returns the total hours and shift count assigned per
//employee (in the same order as `employees`) plus any staffing warnings. hours are just a tally
//for reporting - shift count is what drives scheduling priority. anchors are placed first (forced
//in regardless of availability, weekly targets, or requirement counts), then MID (a small,
//station-less pool - see the comment further down), then AM and PM are filled station-first: every
//required station slot recruits whoever's the best fairness pick among people capable of it,
//before topping up to the day's plain manager/employee headcount with anyone left over. each pass
//round-robins across the 7 days rather than completing one day before starting the next.
fn build_schedule<'e>(
    employees: &'e [Employee],
    shift_types: &[Shift],
    requirements: &[DayRequirements; 7],
    time_off: &[TimeOff],
    anchors: &[Anchor],
) -> (Vec<DaySchedule<'e>>, Vec<f64>, Vec<usize>, Vec<String>) {
    let mut fill = Fill::new(employees.len());
    let mut warnings = Vec::new();

    // a time-off request just overrides that one day's availability to "unavailable" before
    // candidates are built - it doesn't touch employees.txt itself.
    let mut candidates: [Vec<Candidate<'e>>; 7] = std::array::from_fn(|day| {
        let avail = |e: &Employee| {
            if time_off.iter().any(|t| t.day == day && t.name.eq_ignore_ascii_case(&e.name)) {
                (Time::MIDNIGHT, Time::MIDNIGHT)
            } else {
                e.availability[day]
            }
        };
        build_day_candidates(employees, shift_types, avail, &mut warnings, DAY_NAMES[day])
    });

    // anchors are injected as already-scheduled picks before the normal pools run, so
    // count_scheduled/best_candidate treat that person as already placed for the day and won't
    // double-book or re-fill their slot.
    let name_to_idx: HashMap<&str, usize> = employees.iter().enumerate().map(|(i, e)| (e.name.as_str(), i)).collect();
    for anchor in anchors {
        let Some(&idx) = name_to_idx.get(anchor.name.as_str()) else {
            warnings.push(format!("anchor shift for unknown employee '{}' ignored", anchor.name));
            continue;
        };
        let day = anchor.day;
        if fill.scheduled[day].iter().any(|&si| candidates[day][si].idx == idx) {
            warnings.push(format!(
                "{} already has a shift on {} - anchor for {} skipped",
                employees[idx].name, DAY_NAMES[day], anchor.shift.label
            ));
            continue;
        }
        let shift = anchor.shift.clone();
        let hrs = shift.hrs();
        let cand_idx = candidates[day].len();
        candidates[day].push(Candidate { idx, employee: &employees[idx], shift });
        fill.scheduled[day].push(cand_idx);
        fill.hours[idx] += hrs;
        fill.shifts[idx] += 1;
    }

    // MID goes first: it only ever needs 1 person/day, so filling it first barely dents the much
    // bigger AM/PM pools. Filling it last meant AM/PM's much larger appetite (13+ people/day)
    // could - and did - absorb every flexible ("O-C") candidate before MID got a turn, so a day
    // with plenty of flexible people still ended up with zero MID coverage instead of just being
    // one short somewhere in AM/PM. MID doesn't track stations, so it's a plain headcount fill.
    fill_pool_round_robin(&candidates, &mut fill, requirements, Block::Mid, None);

    // AM, then PM: recruit for every required station slot first (rotating which day goes first
    // slot-to-slot, same spread-the-shortfall reasoning fill_pool_round_robin uses day-to-day),
    // then top up whatever's still short of the block's plain manager/employee headcount with
    // anyone left over - station-agnostic, same as the old fill did for everyone.
    let mut rotation = 0;
    for (block, required) in [(Block::Am, AM_REQUIRED.as_slice()), (Block::Pm, PM_REQUIRED.as_slice())] {
        for slot in required {
            fill_station_slot(&candidates, &mut fill, block, slot.station, rotation);
            rotation = (rotation + 1) % 7;
        }
        fill_pool_round_robin(&candidates, &mut fill, requirements, block, Some(true));
        fill_pool_round_robin(&candidates, &mut fill, requirements, block, Some(false));
    }

    for (day, req) in requirements.iter().enumerate() {
        let name = DAY_NAMES[day];
        if count_scheduled(&candidates[day], &fill.scheduled[day], Block::Am, Some(true)) < req.am.managers
            || count_scheduled(&candidates[day], &fill.scheduled[day], Block::Am, Some(false)) < req.am.employees
        {
            warnings.push(format!("{name} AM is short-staffed"));
        }
        if count_scheduled(&candidates[day], &fill.scheduled[day], Block::Mid, None) < req.mid {
            warnings.push(format!("{name} MID is short-staffed"));
        }
        if count_scheduled(&candidates[day], &fill.scheduled[day], Block::Pm, Some(true)) < req.pm.managers
            || count_scheduled(&candidates[day], &fill.scheduled[day], Block::Pm, Some(false)) < req.pm.employees
        {
            warnings.push(format!("{name} PM is short-staffed"));
        }
    }

    let mut schedule: Vec<DaySchedule<'e>> = (0..7)
        .map(|day| {
            let mut assigned: Vec<Assigned<'e>> = fill.scheduled[day]
                .iter()
                .map(|&i| {
                    let c = &candidates[day][i];
                    let station = fill.stations[day].get(&i).copied();
                    Assigned { employee: c.employee, shift: c.shift.clone(), station }
                })
                .collect();
            assigned.sort_by(|a, b| a.employee.name.cmp(&b.employee.name));
            DaySchedule { name: DAY_NAMES[day], req: requirements[day], assigned }
        })
        .collect();

    // most stations are already set from the station-driven fill above; this just reports any
    // required slot nobody eligible could cover, and backfills a station for anyone left without
    // one (e.g. a manager/employee added only to top up headcount).
    for day in schedule.iter_mut() {
        finalize_day_stations(day, &mut warnings);
    }

    (schedule, fill.hours, fill.shifts, warnings)
}

//formats a Time as e.g. "4:00 PM".
fn fmt_time(t: Time) -> String {
    let period = if t.hour() < 12 { "AM" } else { "PM" };
    format!("{}:{:02} {period}", hour12(t), t.minute())
}

fn write_schedule(
    path: &str,
    schedule: &[DaySchedule],
    employees: &[Employee],
    hours: &[f64],
    shifts: &[usize],
    warnings: &[String],
) {
    let mut out = String::new();

    if !warnings.is_empty() {
        writeln!(out, "WARNINGS").unwrap();
        for w in warnings {
            writeln!(out, "  - {w}").unwrap();
        }
        writeln!(out).unwrap();
    }

    for day in schedule {
        writeln!(out, "{}", day.name.to_uppercase()).unwrap();
        writeln!(
            out,
            "  requires: AM {} mgr / {} emp | MID {} | PM {} mgr / {} emp",
            day.req.am.managers, day.req.am.employees, day.req.mid, day.req.pm.managers, day.req.pm.employees
        )
        .unwrap();

        if day.assigned.is_empty() {
            writeln!(out, "  (no one scheduled)").unwrap();
        }
        for a in &day.assigned {
            let role = match a.employee.kind {
                EmployeeKind::Manager => " [Manager]",
                EmployeeKind::UnderSixteen => " [Under 16]",
                EmployeeKind::Typical => "",
            };
            let station = a.station.map(|s| format!(" {{{}}}", s.short())).unwrap_or_default();
            writeln!(
                out,
                "  {:<10} {} - {}  ({}) [{}]{role}{station}",
                a.employee.name,
                fmt_time(a.shift.start),
                fmt_time(a.shift.end),
                a.shift.block.label(),
                a.shift.label
            )
            .unwrap();
        }

        let am_mgr = day.assigned.iter().filter(|a| a.shift.block == Block::Am && matches!(a.employee.kind, EmployeeKind::Manager)).count();
        let am_emp = day.assigned.iter().filter(|a| a.shift.block == Block::Am && !matches!(a.employee.kind, EmployeeKind::Manager)).count();
        let mid_count = day.assigned.iter().filter(|a| a.shift.block == Block::Mid).count();
        let pm_mgr = day.assigned.iter().filter(|a| a.shift.block == Block::Pm && matches!(a.employee.kind, EmployeeKind::Manager)).count();
        let pm_emp = day.assigned.iter().filter(|a| a.shift.block == Block::Pm && !matches!(a.employee.kind, EmployeeKind::Manager)).count();
        let short = am_mgr < day.req.am.managers
            || am_emp < day.req.am.employees
            || mid_count < day.req.mid
            || pm_mgr < day.req.pm.managers
            || pm_emp < day.req.pm.employees;
        writeln!(
            out,
            "  coverage: AM {am_mgr}/{} mgr, {am_emp}/{} emp | MID {mid_count}/{} | PM {pm_mgr}/{} mgr, {pm_emp}/{} emp{}",
            day.req.am.managers,
            day.req.am.employees,
            day.req.mid,
            day.req.pm.managers,
            day.req.pm.employees,
            if short { "  SHORT-STAFFED" } else { "" }
        )
        .unwrap();

        let fmt_stations = |block: Block| {
            station_coverage(day, block)
                .into_iter()
                .map(|(label, ok)| format!("{label}{}", if ok { "+" } else { "-" }))
                .collect::<Vec<_>>()
                .join(" ")
        };
        writeln!(out, "  stations: AM {} | PM {}", fmt_stations(Block::Am), fmt_stations(Block::Pm)).unwrap();
        writeln!(out).unwrap();
    }

    writeln!(out, "WEEKLY SHIFTS").unwrap();
    for ((employee, &n_shifts), &hrs) in employees.iter().zip(shifts.iter()).zip(hours.iter()) {
        writeln!(
            out,
            "  {:<10} {n_shifts}/{} shifts   {hrs:>5.1} hrs",
            employee.name, employee.target_shifts
        )
        .unwrap();
    }

    std::fs::write(path, out).expect("failed to write schedule.txt");
}

//writes the schedule as a spreadsheet: one row per employee, one column per day showing their
//shift time for that day (blank if not scheduled), plus their weekly shift/hour totals.
fn write_schedule_csv(path: &str, schedule: &[DaySchedule], employees: &[Employee], hours: &[f64], shifts: &[usize]) {
    let mut wtr = csv::Writer::from_path(path).expect("failed to write schedule.csv");

    let mut header = vec!["Employee".to_string()];
    header.extend(schedule.iter().map(|d| d.name.to_string()));
    header.push("Shifts".to_string());
    header.push("Hours".to_string());
    wtr.write_record(&header).unwrap();

    for (employee, (&n_shifts, &hrs)) in employees.iter().zip(shifts.iter().zip(hours.iter())) {
        let mut row = vec![employee.name.clone()];
        for day in schedule {
            let cell = day
                .assigned
                .iter()
                .find(|a| std::ptr::eq(a.employee, employee))
                .map(|a| match a.station {
                    Some(s) => format!("{} - {} ({})", fmt_time(a.shift.start), fmt_time(a.shift.end), s.short()),
                    None => format!("{} - {}", fmt_time(a.shift.start), fmt_time(a.shift.end)),
                })
                .unwrap_or_default();
            row.push(cell);
        }
        row.push(n_shifts.to_string());
        row.push(format!("{hrs:.1}"));
        wtr.write_record(&row).unwrap();
    }

    wtr.flush().expect("failed to write schedule.csv");
}

// ---------------------------------------------------------------------------
// interactive CLI menu
// ---------------------------------------------------------------------------

fn read_line() -> String {
    let mut s = String::new();
    std::io::stdin().read_line(&mut s).expect("failed to read input");
    s.trim().to_string()
}

fn prompt(msg: &str) -> String {
    print!("{msg}");
    std::io::stdout().flush().unwrap();
    read_line()
}

//prompts for a 1-based index and removes that entry from `items`, returning whether it did.
fn remove_by_index<T>(items: &mut Vec<T>, msg: &str) -> bool {
    match prompt(msg).parse::<usize>() {
        Ok(i) if i >= 1 && i <= items.len() => {
            items.remove(i - 1);
            true
        }
        _ => false,
    }
}

fn read_employees() -> Vec<Employee> {
    std::fs::read_to_string("data/employees.txt")
        .expect("failed to read data/employees.txt")
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(Employee::read_from_line)
        .collect()
}

fn write_employees(path: &str, employees: &[Employee]) {
    let mut out = String::new();
    for e in employees {
        writeln!(out, "{}", e.to_line()).unwrap();
    }
    std::fs::write(path, out).expect("failed to write employees.txt");
}

type AllData = (Vec<Employee>, Vec<Shift>, [DayRequirements; 7], Vec<TimeOff>, Vec<Anchor>);

fn load_all() -> AllData {
    let employees = read_employees();
    let shift_types = read_shifts("data/shifts.txt");
    let requirements = read_requirements("data/requirements.txt");
    let time_off = read_time_off("data/timeoff.txt");
    let anchors = read_anchors("data/anchors.txt", &shift_types);
    (employees, shift_types, requirements, time_off, anchors)
}

const ANSI_RESET: &str = "\x1b[0m";
const ANSI_BOLD: &str = "\x1b[1m";
const ANSI_DIM: &str = "\x1b[2m";
const ANSI_RED: &str = "\x1b[31m";
const ANSI_GREEN: &str = "\x1b[32m";
const ANSI_CYAN: &str = "\x1b[36m";
const ANSI_YELLOW: &str = "\x1b[33m";

//pretty-prints the schedule straight to the terminal (color-coded coverage, grouped by
//AM/MID/PM per day) - a quicker way to eyeball a run than opening schedule.txt.
fn print_schedule_pretty(schedule: &[DaySchedule], warnings: &[String]) {
    println!();
    if !warnings.is_empty() {
        println!("{ANSI_BOLD}{ANSI_RED}WARNINGS ({}){ANSI_RESET}", warnings.len());
        for w in warnings {
            println!("  {ANSI_YELLOW}!{ANSI_RESET} {w}");
        }
    }

    for day in schedule {
        println!();
        println!("{ANSI_BOLD}{ANSI_CYAN}{:=<60}{ANSI_RESET}", format!("== {} ", day.name.to_uppercase()));

        for block in [Block::Am, Block::Mid, Block::Pm] {
            let mut people: Vec<&Assigned> = day.assigned.iter().filter(|a| a.shift.block == block).collect();
            people.sort_by_key(|a| a.shift.start);
            let mgr_count = people.iter().filter(|a| matches!(a.employee.kind, EmployeeKind::Manager)).count();
            let emp_count = people.len() - mgr_count;

            let (header, ok) = match block {
                Block::Am => (
                    format!("AM    {mgr_count}/{} mgr, {emp_count}/{} emp", day.req.am.managers, day.req.am.employees),
                    mgr_count >= day.req.am.managers && emp_count >= day.req.am.employees,
                ),
                Block::Mid => (format!("MID   {}/{}", people.len(), day.req.mid), people.len() >= day.req.mid),
                Block::Pm => (
                    format!("PM    {mgr_count}/{} mgr, {emp_count}/{} emp", day.req.pm.managers, day.req.pm.employees),
                    mgr_count >= day.req.pm.managers && emp_count >= day.req.pm.employees,
                ),
            };
            let color = if ok { ANSI_GREEN } else { ANSI_RED };
            let stations = if block == Block::Mid {
                String::new()
            } else {
                let parts: Vec<String> = station_coverage(day, block)
                    .into_iter()
                    .map(|(label, ok)| {
                        let c = if ok { ANSI_GREEN } else { ANSI_RED };
                        format!("{c}{label}{ANSI_RESET}")
                    })
                    .collect();
                format!("   stations: {}", parts.join(" "))
            };
            println!(" {ANSI_BOLD}{color}{header}{ANSI_RESET}{stations}");

            if people.is_empty() {
                println!("   {ANSI_DIM}(no one scheduled){ANSI_RESET}");
            }
            for a in people {
                let role = match a.employee.kind {
                    EmployeeKind::Manager => " (Manager)",
                    EmployeeKind::UnderSixteen => " (Under 16)",
                    EmployeeKind::Typical => "",
                };
                let station = a.station.map(|s| format!(" {ANSI_DIM}{{{}}}{ANSI_RESET}", s.short())).unwrap_or_default();
                println!(
                    "   {:<10} {} - {}  {ANSI_DIM}[{}]{ANSI_RESET}{role}{station}",
                    a.employee.name,
                    fmt_time(a.shift.start),
                    fmt_time(a.shift.end),
                    a.shift.label
                );
            }
        }
    }
    println!();
}

fn generate_schedule() {
    let (employees, shift_types, requirements, time_off, anchors) = load_all();
    let (schedule, hours, shifts, warnings) = build_schedule(&employees, &shift_types, &requirements, &time_off, &anchors);
    write_schedule("schedule.txt", &schedule, &employees, &hours, &shifts, &warnings);
    write_schedule_csv("schedule.csv", &schedule, &employees, &hours, &shifts);
    print_schedule_pretty(&schedule, &warnings);
    println!("Schedule written to schedule.txt and schedule.csv");
    if !warnings.is_empty() {
        println!("({} warning(s) - see schedule.txt)", warnings.len());
    }
}

fn preview_warnings() {
    let (employees, shift_types, requirements, time_off, anchors) = load_all();
    let (_schedule, _hours, _shifts, warnings) = build_schedule(&employees, &shift_types, &requirements, &time_off, &anchors);
    println!();
    if warnings.is_empty() {
        println!("No warnings - the week is fully staffed.");
    } else {
        println!("WARNINGS ({}):", warnings.len());
        for w in &warnings {
            println!("  - {w}");
        }
    }
}

//prints a numbered list rendered by `label`, prompts with `msg`, and returns the chosen 0-based
//index, or None if the input wasn't a valid selection. shared by pick_employee/pick_day/pick_shift.
fn pick_index<T>(items: &[T], label: impl Fn(&T) -> String, msg: &str) -> Option<usize> {
    for (i, item) in items.iter().enumerate() {
        println!("  {}) {}", i + 1, label(item));
    }
    prompt(msg).parse::<usize>().ok().filter(|&n| n >= 1 && n <= items.len()).map(|n| n - 1)
}

fn pick_employee(employees: &[Employee]) -> Option<String> {
    pick_index(employees, |e| e.name.clone(), "employee #> ").map(|i| employees[i].name.clone())
}

fn pick_day() -> Option<usize> {
    pick_index(&DAY_NAMES, |d| d.to_string(), "day #> ")
}

fn pick_shift(shift_types: &[Shift]) -> Option<Shift> {
    pick_index(shift_types, |s| format!("[{}] {}", s.block.label(), s.label), "shift #> ").map(|i| shift_types[i].clone())
}

fn menu_time_off() {
    loop {
        let mut time_off = read_time_off("data/timeoff.txt");
        println!();
        println!("--- Time off requests ---");
        if time_off.is_empty() {
            println!("  (none)");
        } else {
            for (i, t) in time_off.iter().enumerate() {
                println!("  {}) {} - {}", i + 1, t.name, DAY_NAMES[t.day]);
            }
        }
        println!("a) add   r) remove   b) back");
        match prompt("> ").as_str() {
            "a" => {
                let employees = read_employees();
                let Some(name) = pick_employee(&employees) else {
                    println!("invalid selection.");
                    continue;
                };
                let Some(day) = pick_day() else {
                    println!("invalid selection.");
                    continue;
                };
                time_off.push(TimeOff { name, day });
                write_time_off("data/timeoff.txt", &time_off);
                println!("added.");
            }
            "r" => {
                if remove_by_index(&mut time_off, "remove which #? > ") {
                    write_time_off("data/timeoff.txt", &time_off);
                    println!("removed.");
                } else {
                    println!("no such entry.");
                }
            }
            "b" | "" => break,
            other => println!("unrecognized option '{other}'"),
        }
    }
}

fn menu_anchor_shift() {
    loop {
        let shift_types = read_shifts("data/shifts.txt");
        let mut anchors = read_anchors("data/anchors.txt", &shift_types);
        println!();
        println!("--- Anchor shifts (forced onto the schedule before anything else is filled) ---");
        if anchors.is_empty() {
            println!("  (none)");
        } else {
            for (i, a) in anchors.iter().enumerate() {
                println!("  {}) {} - {} [{}] {}", i + 1, a.name, DAY_NAMES[a.day], a.shift.block.label(), a.shift.label);
            }
        }
        println!("a) add single day   w) add a person's whole week (row)   c) add a whole day for several people (column)");
        println!("r) remove   b) back");
        match prompt("> ").as_str() {
            "a" => {
                let employees = read_employees();
                let Some(name) = pick_employee(&employees) else {
                    println!("invalid selection.");
                    continue;
                };
                let Some(day) = pick_day() else {
                    println!("invalid selection.");
                    continue;
                };
                println!("pick a shift:");
                let Some(shift) = pick_shift(&shift_types) else {
                    println!("invalid selection.");
                    continue;
                };
                anchors.push(Anchor { name, day, shift });
                write_anchors("data/anchors.txt", &anchors);
                println!("added.");
            }
            "w" => {
                let employees = read_employees();
                let Some(name) = pick_employee(&employees) else {
                    println!("invalid selection.");
                    continue;
                };
                println!("pick the shift {name} works each day - leave blank to skip a day (they'll be scheduled normally that day).");
                for (i, s) in shift_types.iter().enumerate() {
                    println!("  {}) [{}] {}", i + 1, s.block.label(), s.label);
                }
                let mut added = 0;
                for (day, day_name) in DAY_NAMES.iter().enumerate() {
                    println!("{day_name}:");
                    let peek = prompt("  shift #, or blank to skip> ");
                    if peek.is_empty() {
                        continue;
                    }
                    match peek.parse::<usize>().ok().filter(|&n| n >= 1 && n <= shift_types.len()) {
                        Some(n) => {
                            anchors.push(Anchor { name: name.clone(), day, shift: shift_types[n - 1].clone() });
                            added += 1;
                        }
                        None => println!("  invalid selection, skipping {day_name}."),
                    }
                }
                write_anchors("data/anchors.txt", &anchors);
                println!("added {added} day(s) for {name}.");
            }
            "c" => {
                let employees = read_employees();
                let Some(day) = pick_day() else {
                    println!("invalid selection.");
                    continue;
                };
                println!("adding anchors for {} - pick an employee then a shift, repeating for everyone that day.", DAY_NAMES[day]);
                let mut added = 0;
                loop {
                    let Some(name) = pick_employee(&employees) else {
                        break;
                    };
                    println!("pick a shift:");
                    let Some(shift) = pick_shift(&shift_types) else {
                        println!("invalid selection.");
                        continue;
                    };
                    anchors.push(Anchor { name, day, shift });
                    added += 1;
                    if !prompt("add another for this day? (y/N) > ").eq_ignore_ascii_case("y") {
                        break;
                    }
                }
                write_anchors("data/anchors.txt", &anchors);
                println!("added {added} anchor(s) for {}.", DAY_NAMES[day]);
            }
            "r" => {
                if remove_by_index(&mut anchors, "remove which #? > ") {
                    write_anchors("data/anchors.txt", &anchors);
                    println!("removed.");
                } else {
                    println!("no such entry.");
                }
            }
            "b" | "" => break,
            other => println!("unrecognized option '{other}'"),
        }
    }
}

fn apply_tags(e: &mut Employee, tags: &str) {
    let (kind, target_shifts, stations) = parse_tags(tags);
    e.kind = kind;
    e.target_shifts = target_shifts;
    e.stations = stations;
}

fn edit_employee() {
    let mut employees = read_employees();
    let Some(name) = pick_employee(&employees) else {
        println!("invalid selection.");
        return;
    };
    let idx = employees.iter().position(|e| e.name == name).unwrap();

    loop {
        let e = &employees[idx];
        println!();
        println!("editing {}", e.name);
        for (i, (label, (s, en))) in DAY_NAMES.iter().zip(e.availability.iter()).enumerate() {
            println!("  {}) {label}: {}", i + 1, fmt_availability(*s, *en));
        }
        println!("  8) tags (currently: {})", employee_tags_str(e));
        println!("  9) done");
        match prompt("edit which? > ").as_str() {
            "9" | "" => break,
            "8" => {
                let new_tags = prompt("new tags e.g. '{Manager} {DAYS: 5} { F(O, C) M(O, C) DT(O, C) KT-T(O, C) KT-D(O, C) }' > ");
                apply_tags(&mut employees[idx], &new_tags);
            }
            n => match n.parse::<usize>() {
                Ok(day_n) if (1..=7).contains(&day_n) => {
                    let val = prompt(&format!("new availability for {} (e.g. O-4pm, 4pm-C, X) > ", DAY_NAMES[day_n - 1]));
                    employees[idx].availability[day_n - 1] = parse_availability(&val);
                }
                _ => println!("unrecognized option."),
            },
        }
    }

    write_employees("data/employees.txt", &employees);
    println!("saved.");
}

fn add_employee() {
    let mut employees = read_employees();
    let name = prompt("name > ").to_uppercase();
    if name.is_empty() {
        println!("cancelled.");
        return;
    }
    if employees.iter().any(|e| e.name == name) {
        println!("an employee named '{name}' already exists.");
        return;
    }
    let mut availability = [(Time::MIDNIGHT, Time::MIDNIGHT); 7];
    for (day, slot) in DAY_NAMES.iter().zip(availability.iter_mut()) {
        let val = prompt(&format!("{day} availability (e.g. O-4pm, 4pm-C, X) > "));
        *slot = parse_availability(&val);
    }
    let tags = prompt("tags e.g. '{Manager} {DAYS: 5} { F(O, C) M(O, C) DT(O, C) KT-T(O, C) KT-D(O, C) }' > ");
    let (kind, target_shifts, stations) = parse_tags(&tags);
    employees.push(Employee { name, kind, target_shifts, availability, stations });
    write_employees("data/employees.txt", &employees);
    println!("added.");
}

fn remove_employee() {
    let mut employees = read_employees();
    let Some(name) = pick_employee(&employees) else {
        println!("invalid selection.");
        return;
    };
    employees.retain(|e| e.name != name);
    write_employees("data/employees.txt", &employees);
    println!("removed {name}.");
}

fn print_requirements(req: &[DayRequirements; 7]) {
    println!();
    println!("        MON     TUE     WED     THU     FRI     SAT     SUN");
    print!("AM  ");
    for d in req {
        print!("  {} {} ", d.am.managers, d.am.employees);
    }
    println!();
    print!("MID ");
    for d in req {
        print!("   {}   ", d.mid);
    }
    println!();
    print!("PM  ");
    for d in req {
        print!("  {} {} ", d.pm.managers, d.pm.employees);
    }
    println!();
}

fn edit_requirements() {
    let mut req = read_requirements("data/requirements.txt");
    loop {
        print_requirements(&req);
        println!("which row? a) AM   m) MID   p) PM   b) back");
        let row = prompt("> ");
        let row = row.as_str();
        if row == "b" || row.is_empty() {
            break;
        }
        if !["a", "m", "p"].contains(&row) {
            println!("unrecognized option.");
            continue;
        }
        let Some(day) = pick_day() else {
            println!("invalid selection.");
            continue;
        };
        let day_req = &mut req[day];
        match row {
            "a" => {
                let managers = prompt("managers > ").parse().unwrap_or(day_req.am.managers);
                let employees = prompt("employees > ").parse().unwrap_or(day_req.am.employees);
                day_req.am = Requirement { managers, employees };
            }
            "p" => {
                let managers = prompt("managers > ").parse().unwrap_or(day_req.pm.managers);
                let employees = prompt("employees > ").parse().unwrap_or(day_req.pm.employees);
                day_req.pm = Requirement { managers, employees };
            }
            "m" => {
                day_req.mid = prompt("headcount > ").parse().unwrap_or(day_req.mid);
            }
            _ => unreachable!(),
        }
        write_requirements("data/requirements.txt", &req);
        println!("saved.");
    }
}

fn menu_edit_wizard() {
    loop {
        println!();
        println!("--- Edit wizard ---");
        println!("1) Edit an employee's availability/tags");
        println!("2) Add a new employee");
        println!("3) Remove an employee");
        println!("4) Edit requirements");
        println!("5) back");
        match prompt("> ").as_str() {
            "1" => edit_employee(),
            "2" => add_employee(),
            "3" => remove_employee(),
            "4" => edit_requirements(),
            "5" | "" => break,
            other => println!("unrecognized option '{other}'"),
        }
    }
}

fn main() {
    loop {
        println!();
        println!("=== dq_sched ===");
        println!("1) Generate schedule");
        println!("2) Request time off");
        println!("3) Add anchor shift");
        println!("4) Edit employees & requirements");
        println!("5) Preview warnings");
        println!("6) Exit");
        match prompt("> ").as_str() {
            "1" => generate_schedule(),
            "2" => menu_time_off(),
            "3" => menu_anchor_shift(),
            "4" => menu_edit_wizard(),
            "5" => preview_warnings(),
            "6" | "" => break,
            other => println!("unrecognized option '{other}'"),
        }
    }
}
