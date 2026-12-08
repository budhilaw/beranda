use crate::{AppState, stats, subscribe, util};
use std::time::Duration;

/// The small chores that run once a minute while the site is up.
pub fn start(app: AppState) {
    tokio::spawn(async move {
        let mut last_purge = 0;
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if let Err(e) = stats::flush(&app).await {
                eprintln!("could not save page views: {e:?}");
            }
            if let Err(e) = subscribe::announce_due(&app).await {
                eprintln!("could not announce new posts: {e:?}");
            }
            let now = util::now();
            if now - last_purge >= 86_400 {
                last_purge = now;
                let today = stats::day_of(now, app.site().utc_offset);
                if let Err(e) = app.db.run(move |c| stats::purge(c, today)).await {
                    eprintln!("could not clear old page views: {e:?}");
                }
            }
        }
    });
}
