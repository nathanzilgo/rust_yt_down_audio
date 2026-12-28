use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::HeaderMap;

/// Sliding-window limiter keyed by client IP. In-memory and per-instance, so with
/// Cloud Run autoscaling the effective limit is `limit * instances`; good enough to
/// stop casual abuse of the public endpoint without adding external state.
pub struct RateLimiter {
    limit: usize,
    window: Duration,
    hits: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

impl RateLimiter {
    pub fn new(limit: usize, window: Duration) -> Self {
        Self {
            limit,
            window,
            hits: Mutex::new(HashMap::new()),
        }
    }

    /// Reads `RATE_LIMIT_PER_HOUR` (default 5). `0` disables limiting.
    pub fn from_env() -> Self {
        let limit = std::env::var("RATE_LIMIT_PER_HOUR")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(5);
        Self::new(limit, Duration::from_secs(3600))
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Records a request. `Err` carries how long until the caller may retry.
    pub fn check(&self, ip: IpAddr) -> Result<(), Duration> {
        self.check_at(ip, Instant::now())
    }

    fn check_at(&self, ip: IpAddr, now: Instant) -> Result<(), Duration> {
        if self.limit == 0 {
            return Ok(());
        }
        let mut hits = self.hits.lock().unwrap_or_else(|e| e.into_inner());

        // Drop idle entries so the map can't grow without bound.
        hits.retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) < self.window));

        let q = hits.entry(ip).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) >= self.window) {
            q.pop_front();
        }
        if q.len() >= self.limit {
            let oldest = *q.front().expect("limit > 0 implies a hit exists");
            return Err(self.window.saturating_sub(now.duration_since(oldest)));
        }
        q.push_back(now);
        Ok(())
    }
}

/// Best-effort client IP. Cloud Run appends the real client address to the end of
/// `X-Forwarded-For`, so the last entry is the one that can't be spoofed by the caller.
pub fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> IpAddr {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or_else(|| peer.ip())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([10, 0, 0, n])
    }

    #[test]
    fn blocks_after_limit_and_reports_retry_after() {
        let rl = RateLimiter::new(2, Duration::from_secs(60));
        let t0 = Instant::now();
        assert!(rl.check_at(ip(1), t0).is_ok());
        assert!(rl.check_at(ip(1), t0 + Duration::from_secs(10)).is_ok());
        let wait = rl.check_at(ip(1), t0 + Duration::from_secs(20)).unwrap_err();
        assert_eq!(wait, Duration::from_secs(40));
    }

    #[test]
    fn window_expires_and_ips_are_independent() {
        let rl = RateLimiter::new(1, Duration::from_secs(60));
        let t0 = Instant::now();
        assert!(rl.check_at(ip(1), t0).is_ok());
        assert!(rl.check_at(ip(2), t0).is_ok());
        assert!(rl.check_at(ip(1), t0 + Duration::from_secs(30)).is_err());
        assert!(rl.check_at(ip(1), t0 + Duration::from_secs(61)).is_ok());
    }

    #[test]
    fn zero_disables_limiting() {
        let rl = RateLimiter::new(0, Duration::from_secs(60));
        for _ in 0..100 {
            assert!(rl.check(ip(1)).is_ok());
        }
    }

    #[test]
    fn client_ip_prefers_last_forwarded_entry() {
        let peer: SocketAddr = "192.0.2.1:1234".parse().unwrap();
        let mut h = HeaderMap::new();
        assert_eq!(client_ip(&h, peer), peer.ip());
        h.insert("x-forwarded-for", "1.1.1.1, 203.0.113.9".parse().unwrap());
        assert_eq!(client_ip(&h, peer), "203.0.113.9".parse::<IpAddr>().unwrap());
        h.insert("x-forwarded-for", "garbage".parse().unwrap());
        assert_eq!(client_ip(&h, peer), peer.ip());
    }
}
