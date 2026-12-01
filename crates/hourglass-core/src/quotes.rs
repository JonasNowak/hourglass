//! Quote corpus (§6): built-in, dated, deterministic, offline. One per day;
//! the Daily Quote surface (§12) uses the same function.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quote {
    pub text: &'static str,
    pub author: &'static str,
}

const CORPUS: &[Quote] = &[
    Quote { text: "Well begun is half done.", author: "Aristotle" },
    Quote { text: "Focus on being productive instead of busy.", author: "Tim Ferriss" },
    Quote { text: "The way to get started is to quit talking and begin doing.", author: "Walt Disney" },
    Quote { text: "It always seems impossible until it's done.", author: "Nelson Mandela" },
    Quote { text: "Amateurs sit and wait for inspiration, the rest of us just get up and go to work.", author: "Stephen King" },
    Quote { text: "You don't have to be great to start, but you have to start to be great.", author: "Zig Ziglar" },
    Quote { text: "Concentrate all your thoughts upon the work in hand.", author: "Alexander Graham Bell" },
    Quote { text: "Simplicity is the ultimate sophistication.", author: "Leonardo da Vinci" },
    Quote { text: "Done is better than perfect.", author: "Sheryl Sandberg" },
    Quote { text: "Small deeds done are better than great deeds planned.", author: "Peter Marshall" },
    Quote { text: "The secret of getting ahead is getting started.", author: "Mark Twain" },
    Quote { text: "What you do every day matters more than what you do once in a while.", author: "Gretchen Rubin" },
    Quote { text: "Motivation gets you going, but discipline keeps you growing.", author: "John C. Maxwell" },
    Quote { text: "Either you run the day or the day runs you.", author: "Jim Rohn" },
    Quote { text: "Do the hard jobs first. The easy jobs will take care of themselves.", author: "Dale Carnegie" },
    Quote { text: "Energy and persistence conquer all things.", author: "Benjamin Franklin" },
    Quote { text: "Nothing will work unless you do.", author: "Maya Angelou" },
    Quote { text: "Action is the foundational key to all success.", author: "Pablo Picasso" },
    Quote { text: "The best way out is always through.", author: "Robert Frost" },
    Quote { text: "Quality is not an act, it is a habit.", author: "Aristotle" },
    Quote { text: "Lost time is never found again.", author: "Benjamin Franklin" },
    Quote { text: "Discipline is choosing between what you want now and what you want most.", author: "Abraham Lincoln" },
    Quote { text: "Start where you are. Use what you have. Do what you can.", author: "Arthur Ashe" },
    Quote { text: "It is not that we have a short time to live, but that we waste a lot of it.", author: "Seneca" },
    Quote { text: "Perfection is not attainable, but if we chase perfection we can catch excellence.", author: "Vince Lombardi" },
    Quote { text: "The man who moves a mountain begins by carrying away small stones.", author: "Confucius" },
    Quote { text: "How we spend our days is, of course, how we spend our lives.", author: "Annie Dillard" },
    Quote { text: "You can do anything, but not everything.", author: "David Allen" },
    Quote { text: "Slow and steady wins the race.", author: "Aesop" },
    Quote { text: "Whenever you are asked if you can do a job, tell 'em, 'Certainly I can!' Then get busy and find out how to do it.", author: "Theodore Roosevelt" },
    Quote { text: "Work gives you meaning and purpose, and life is empty without it.", author: "Stephen Hawking" },
    Quote { text: "Never leave till tomorrow what you can do today.", author: "Thomas Jefferson" },
];

/// Deterministic quote of the day (§6/§12): indexed by local day.
pub fn quote_of_day(day_index: i64) -> Quote {
    CORPUS[day_index.rem_euclid(CORPUS.len() as i64) as usize]
}

pub fn corpus_len() -> usize {
    CORPUS.len()
}
