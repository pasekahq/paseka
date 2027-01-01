# ADR-0202: The night reads whole cards of people and asks the owner what it cannot settle

Status: accepted
Date: 2026-12-25
Affects: crates/garden, crates/engine, contract:C7
Relates to: ADR-0078 (the night and its stages), ADR-0096 (the judge of new facts, its supersede rule, `reconcile_review` and `reconcile_undo`), ADR-0178 (entity merges and splits), ADR-0199 (the card of a person and the summaries)

## Context

The judge of stage d compares a new fact with at most five near facts, stage e compares two
entities and stage g writes a summary. None of them reads a card as a whole, so a card may hold two
cities of residence that no hint paired, a job that ended beside the next one, or a fact about a
namesake. A contradiction the judge finds goes to the digest, which holds well over a thousand open
items on an imported history and which nobody is asked about. On 2026-12-25 the owner asked for a
check that looks at the fields of a card and sees that they contradict each other.

## Decision

1. **What is read** (C7 0.30.0, `card_take`, additive). One person at a time: the owner, then the
   people close to them, then those with `min_facts` or more usable facts, who have a fact not checked
   yet. The usable facts are those a summary may rest on (ADR-0199 section 7) and those of an
   attribute labelled `unconfirmed`, since an old city is what the check looks for. The answer
   holds the *core*, every such fact with an attribute, and up to `limit` facts not checked yet,
   newest first, each with its attribute and when it was said. A fact is checked once, against the
   core and the others of its window, so a card of thousands of facts is read in windows, over
   several nights if its money ends. `card_checked` (schema 26) keeps which facts were checked.
   *Close* are the people the owner marked important and, of those with 50 current facts or more, the
   20 with the most: an owner who marked nobody still has close people, and the garden knows most
   about them. The bound keeps the questions few.

2. **The check** (stage h of `paseka-engine night`, after the judge and the merges and before the
   summaries). A model reads the window and names findings: `duplicate`, `supersedes`,
   `contradiction` or `other_person`. Address, city and country are one residence, so a city and
   the country it is in agree. Every finding but a duplicate is then checked by a second call
   against the lines of the sources both facts came from, read from the archive around the time each
   was said: `confirmed` keeps the finding, `first` or `second` names the fact that holds, which
   supersedes the other, `unsure` turns it into a contradiction the owner is
   asked about, `refuted` drops it. A finding neither of whose
   sources can be read is judged by the texts and the dates of its facts; `unsure` is kept for what
   only the owner can tell. The order is
   the owner first, then one window per person in turn. The route is the night's; the money is
   a tenth of the run's budget (`CARD_SHARE`) beside stages a and c; without them stages g and h
   halve it, or the one selected has it whole.

3. **What is applied** (`card_done`). The garden applies a finding by the code and the rules of the
   judge of ADR-0096: a duplicate is retracted in favour of the other fact, a superseded fact stays
   believed outside the interval of its successor, but a plan that never began is retracted whole
   (amendment of 2026-12-30 to ADR-0096). The sources were read, so the rank of a source
   does not stop a supersede here as it does there: a fact observed later that holds from no earlier
   replaces any but the owner's own word. A supersede still forbidden and a contradiction
   become an open digest item, which marks both facts `disputed`. Each is a row of
   `reconcile_judgement`, so `reconcile_review` lists it and `reconcile_undo` reverses it, and a
   pair the owner kept apart is left alone. No fact is deleted. `other_person` changes no fact: it
   is only a question. The check never merges two people and never moves a fact by itself.

4. **Questions** (`card_question`, `card_answer`). A contradiction or `other_person` found on a card
   is a row of `card_question` (schema 26). `card_question` answers one open question at a time,
   the oldest about the owner first, then about close people, and the number open; those about
   anyone else are kept and not asked, and so are those of `other_person` after a person's first
   three: a card that mixes several people is a wrong merge to undo, not dozens of questions. A question closes by itself once its digest item is closed
   or one of its facts is no longer current. `card_answer` applies the owner's words: `first` or
   `second` holds (the digest's `accept` and `reject`), `both` (the change is undone and the pair
   kept apart; for `other_person`, the fact is about this person), or `move`, which splits the
   fact off to the entity named (ADR-0178 section 10). The engine shows the next question by
   `garden_review` with `list` `questions`, and `garden_answer` hands over the answer, in the
   owner's own turns only.

   Who a person is is asked by methods of its own (C7 0.34.0, `who_question`, `who_answer` and
   `who_undo`, additive), one question at a time, on the owner's wish and never pushed. The engine
   shows the next one by `garden_review` with `list` `people`, a queue apart from `questions`.
   `garden_answer` hands over the answer by the ids of the question's `people` and takes one back by
   `undo`, in the owner's own turns only. An existing person is given by an id the garden gave or by
   a name it knows for sure (`people_named`); an unknown or ambiguous name is refused, and
   nobody new is made of it.
   - *What is asked.* Two kinds. A `pair` is two live people whose newest verdict of the merge judge
     is `unsure`, or `same` without a merge; or two who bear one whole name of two words or more, each
     hold a Telegram id and have no phone or email in common, whom the judge is not offered (ADR-0178
     section 11). No pair is asked about while a split or an answer keeps the two apart, nor
     namesakes whose newest verdict is `different`. An `unnamed` one is a live person, none of whose
     names and aliases has a word of the garden's list of given names or two words of letters. A
     handle, an emoji and a number are no names. The list is short, so a real name of a
     single word that it lacks counts as no name and is asked about once. The owner is never
     asked about, nor a card with fewer than 5 current facts (of a pair, the bigger one). The biggest
     card comes first, then the ids decide. A person in an open pair is asked about as the pair
     only. The questions are derived at every read, no row keeps one.
   - *What is told* of each person: id, name, aliases, the number of current facts, when a source
     first and last said one of them, the channel most of their sources name, and up to three facts,
     those that tell a tie, work or a place first; of a pair also the judge's reason. The attribute
     and the words of a fact tell it, by a short English and Russian list (`telling_words.txt`), the
     Russian ones by stem; a fact whose words are not on it ranks behind. A name, an alias, a fact or
     a reason that holds a phone, an email or an account number is not told.
   - *Answers*, each one unit of work and a row of `who_answers` (schema 29). `same` merges the pair
     as the night does, retracting what clashes; `person` merges the unnamed one into the person
     given; `name` gives them a name, the old one stays an alias, and is refused when another live
     person bears it, whom the refusal names; `different` keeps the pair from the owner and from the
     judge, also after a side is merged into somebody else; `unknown` closes the question alone, so
     the night still judges a refused pair again.
   - *Undo.* `who_undo` reverses an answer by its id: the merge and its retractions, the old name,
     the closed question. The pair gets no verdict, so it can be asked about and judged as before the
     answer. It is refused when the person was merged on or renamed since. An answer and its undo are
     entries of the decision journal, which a rebuilt garden takes once each (ADR-0178 section 10).
     Whoever bears a name given again there is not asked about, also when the import had made
     another person of that name and the two were merged.

5. **Places of residence** (C7 0.31.0, `PersonCard.homes` and `CardDoneRequest.homes`, additive).
   Two or more current facts that each tell where one person lives are a conflict no matter when they
   were read: a fact checked once is not checked again, so two of them opened by a correction of
   dates, a merge or an undo passed unseen. Which attributes tell it is `paseka_lasting::residence`,
   by the words of the name: `home_city`, `address`, `country_of_residence`, not `birth_city` or
   `legal_address`. `card_take` offers a person with two or more of them, whatever the number of
   their other facts, until each was compared with the others; `home_checked` (schema 27) keeps which
   were, so a new or restored one brings all of them back. The stage compares them before it reads
   the card, in one call with the lines of all their sources, and every fact gets a state: it holds
   now and agrees with the rest, another replaced it, it repeats another of its attribute, or nothing
   tells. The first
   is no change, the others are `supersedes`, `duplicate` and `contradiction` by the rules of section
   3. A fact the answer leaves out, two of one attribute that are both said to hold and a circle
   are contradictions, so none stays open in silence. A place whose dispute ended within the
   request because the other fact was closed after it is not marked and is compared again.

## Consequences

- Two facts neither of which has an attribute are compared only within a window or by the judge's
  hints.
- Facts that wait for the judge are not usable yet; they are checked once judged.
- The check costs at most two calls per window, one more for a person whose places of residence
  were not compared, and is limited by its share of the run's budget.
