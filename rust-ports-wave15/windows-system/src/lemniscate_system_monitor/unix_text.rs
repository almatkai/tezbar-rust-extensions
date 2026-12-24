//! Reading the text that `ps` and `vm_stat` print on a Mac.
use super::Process;

/// "1-02:03:04", "2:03:04" or "3:04.56" in milliseconds.
pub fn duration(text: &str) -> Option<f64> {
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (days.parse::<f64>().ok()?, clock),
        None => (0.0, text),
    };
    let mut seconds = 0.0;
    for part in clock.split(':') {
        seconds = seconds * 60.0 + part.parse::<f64>().ok()?;
    }
    Some((days * 86_400.0 + seconds) * 1000.0)
}

/// One line of `ps -axo pid=,ppid=,lstart=,time=,rss=,comm=`.
pub fn process(line: &str) -> Option<Process> {
    let mut rest = line;
    let mut next = || {
        rest = rest.trim_start();
        let (word, tail) = rest.split_at(rest.find(' ').unwrap_or(rest.len()));
        rest = tail;
        (!word.is_empty()).then_some(word)
    };
    let pid = next()?.parse().ok()?;
    let parent = next()?.parse().ok()?;
    let started = (0..5).map(|_| next()).collect::<Option<Vec<_>>>()?.join(" ");
    let started = chrono::NaiveDateTime::parse_from_str(&started, "%a %b %e %H:%M:%S %Y").ok()?;
    let cpu = duration(next()?)?;
    let memory = next()?.parse::<u64>().ok()? * 1024;
    let path = rest.trim();
    // Programs in an app bundle are known by the name of the bundle.
    let app = path.split('/').find_map(|part| part.strip_suffix(".app")).unwrap_or_default();
    Some(Process {
        pid,
        parent,
        started: u64::try_from(started.and_utc().timestamp()).ok()?,
        name: path.rsplit('/').next().unwrap_or(path).to_owned(),
        description: app.to_owned(),
        cpu,
        memory,
    })
}

/// Bytes in use from `vm_stat`: active, wired and compressed pages.
pub fn memory_used(text: &str) -> Option<u64> {
    let page: u64 = text.split("page size of ").nth(1)?.split(' ').next()?.parse().ok()?;
    let count = |label: &str| -> Option<u64> {
        let line = text.lines().find_map(|line| line.strip_prefix(label))?;
        line.trim_start_matches(':').trim().trim_end_matches('.').parse().ok()
    };
    let compressed = count("Pages occupied by compressor").unwrap_or(0);
    Some((count("Pages active")? + count("Pages wired down")? + compressed) * page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_understood() {
        assert_eq!(duration("0:01.50"), Some(1500.0));
        assert_eq!(duration("2:00:00"), Some(7_200_000.0));
        assert_eq!(duration("1-00:00:01"), Some(86_401_000.0));
        assert_eq!(duration("soon"), None);
    }

    #[test]
    fn a_ps_line_with_spaces_in_the_path() {
        let line = "  501     1 Thu Mar  5 14:07:09 2026     1:02.50  20480 /Applications/Веб 🙂.app/Contents/MacOS/Web Helper";
        let found = process(line).unwrap();
        assert_eq!((found.pid, found.parent, found.memory), (501, 1, 20480 * 1024));
        assert_eq!((found.name.as_str(), found.description.as_str()), ("Web Helper", "Веб 🙂"));
        assert_eq!(found.cpu, 62_500.0);
        for bad in ["", "501", "a b c", "1 1 Thu Mar 5 14:07:09 2026 x y z"] {
            assert!(process(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn memory_is_summed_from_pages() {
        let text = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free:     100.\n\
                    Pages active:   10.\nPages wired down:   5.\nPages occupied by compressor:  1.\n";
        assert_eq!(memory_used(text), Some(16 * 16384));
        assert_eq!(memory_used("nothing"), None);
    }
}
