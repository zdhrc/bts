//! The runtime the English functions share in generated code.
//!
//! Generated agents and scorers run the same functions data generation runs in
//! Rust. This is their text in Python and TypeScript, with the packaged vocabulary
//! and rules embedded as data. Every function goes through one entry point,
//! `_language_english(operation, args, random)`. The test below runs a fixed set of
//! calls through all three and compares what they return.

use crate::mocking::ScorerLang;

const PY_ENGLISH: &str = r#"_english_space = "\t\n\v\f\r \u0085\u00a0\u1680\u2000\u2001\u2002\u2003\u2004\u2005\u2006\u2007\u2008\u2009\u200a\u2028\u2029\u202f\u205f\u3000"
_english_space_pattern = r"[\u0009-\u000d\u0020\u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]"

def _english_object(value, fields, defaults=None):
    if type(value) is not dict or any(key not in fields for key in value):
        raise ValueError("invalid English object fields")
    result = dict(defaults or {})
    result.update(value)
    return result

def _english_enum(value, choices):
    if type(value) is not str or value not in choices:
        raise ValueError("invalid English option")
    return value

def _english_string(value):
    if type(value) is not str:
        raise ValueError("expected English string")
    return value

def _english_array(value):
    if type(value) is not list:
        raise ValueError("expected English array")
    return value

def _english_fragment(value):
    value = _english_string(value)
    if not value or value.strip(_english_space) != value or any(ord(c) < 32 or 127 <= ord(c) <= 159 or c in "?!;,\u2028\u2029" for c in value) or value.endswith(".") or _english_re.search(r"\." + _english_space_pattern, value):
        raise ValueError("invalid English fragment")
    return value

def _english_subject(value):
    value = _english_object(value, ["text", "person", "number"], {"person": "third", "number": "singular"})
    text = _english_fragment(value.get("text"))
    person = _english_enum(value["person"], ["first", "second", "third"])
    number = _english_enum(value["number"], ["singular", "plural"])
    expected = {"I": ("first", "singular"), "we": ("first", "plural"), "We": ("first", "plural"), "he": ("third", "singular"), "He": ("third", "singular"), "she": ("third", "singular"), "She": ("third", "singular"), "it": ("third", "singular"), "It": ("third", "singular"), "they": ("third", "plural"), "They": ("third", "plural")}.get(text)
    if expected is not None and expected != (person, number) or text in ["you", "You"] and person != "second":
        raise ValueError("pronoun agreement mismatch")
    return value

def _english_verb(value):
    if type(value) is str:
        if value not in _EnglishData.data["verbs"]:
            raise ValueError(f'unknown English verb "{value}", supply its five explicit forms')
        return _EnglishData.data["verbs"][value]
    fields = ["base", "third_person_singular", "past", "past_participle", "present_participle"]
    value = _english_object(value, fields)
    if any(type(value.get(key)) is not str or _english_re.fullmatch(r"[a-z]+", value[key]) is None for key in fields):
        raise ValueError("invalid English verb forms")
    if value["base"] == "be" and value != _EnglishData.data["verbs"]["be"]:
        raise ValueError("invalid forms of be")
    return value

def _english_clause(value, condition=False):
    fields = ["subject", "predicate", "polarity", "tense", "aspect"] + ([] if condition else ["modal", "form", "asks", "polite"])
    clause = _english_object(value, fields, {"polarity": "positive", "tense": "present", "aspect": "simple"})
    clause["subject"] = _english_subject(clause.get("subject"))
    predicate = _english_object(clause.get("predicate"), ["verb", "complement"])
    predicate["verb"] = _english_verb(predicate.get("verb"))
    if predicate.get("complement") is not None:
        _english_fragment(predicate["complement"])
    clause["predicate"] = predicate
    _english_enum(clause["polarity"], ["positive", "negative"])
    _english_enum(clause["tense"], ["present", "past", "future"])
    _english_enum(clause["aspect"], ["simple", "progressive", "perfect", "perfect_progressive"])
    clause["form"] = "statement" if condition else _english_enum(clause.get("form", "statement"), ["statement", "question", "command"])
    clause["asks"] = None if condition else clause.get("asks")
    if clause["asks"] is not None:
        _english_enum(clause["asks"], ["how", "when", "where", "why"])
    clause["polite"] = None if condition else clause.get("polite")
    if clause["polite"] is not None and not isinstance(clause["polite"], bool):
        raise ValueError("polite must be a boolean")
    clause["modal"] = None if condition else clause.get("modal")
    if clause["modal"] is not None:
        _english_enum(clause["modal"], ["can", "could", "may", "might", "must", "should", "will", "would"])
        if clause["tense"] != "present":
            raise ValueError("modal clauses require present tense")
    return clause

def _english_sentence(value):
    sentence = _english_object(value, ["clause", "condition"])
    sentence["clause"] = _english_clause(sentence.get("clause"))
    if sentence.get("condition") is not None:
        sentence["condition"] = _english_clause(sentence["condition"], True)
    return sentence

def _english_render_options(value):
    options = _english_object(value, ["negation", "condition_position"], {"negation": "expanded", "condition_position": "before"})
    _english_enum(options["negation"], ["expanded", "contracted"])
    _english_enum(options["condition_position"], ["before", "after"])
    return options

class _EnglishUnsupported(ValueError):
    pass

def _english_contract(auxiliary):
    return next((row[2] for row in _EnglishData.data["negations"] if row[0] == auxiliary), None)

def _english_start(text):
    first = text.split(" ")[0]
    ordinary = "a" <= first[:1] <= "z" and all("a" <= c <= "z" or c in "'-" for c in first)
    return text[0].upper() + text[1:] if ordinary else text

def _english_render_clause(clause, style):
    subject, predicate = clause["subject"], clause["predicate"]
    verb = predicate["verb"]
    third = subject["person"] == "third" and subject["number"] == "singular"
    past = clause["tense"] == "past"
    be = ("was" if subject["person"] in ["first", "third"] and subject["number"] == "singular" else "were") if past else ("am" if subject["person"] == "first" and subject["number"] == "singular" else "is" if third else "are")
    have = "had" if past else "has" if third else "have"
    do = "did" if past else "does" if third else "do"
    modal = clause["modal"] or ("will" if clause["tense"] == "future" else None)
    aspect = clause["aspect"]
    negative, question = clause["polarity"] == "negative", clause["form"] == "question"
    if clause["asks"] is not None and not question:
        raise _EnglishUnsupported("only a question asks how, when, where or why")
    if clause["form"] == "command":
        if subject["person"] != "second":
            raise _EnglishUnsupported("a command is said to the second person")
        if clause["modal"] is not None or clause["tense"] != "present" or aspect != "simple":
            raise _EnglishUnsupported("a command takes no modal and is in the simple present")
        start = ("don't" if style == "contracted" else "do not") if negative else None
        return " ".join(part for part in ["please" if clause["polite"] else None, start, verb["base"], predicate.get("complement")] if part)
    if clause["polite"] and (not question or modal is None or clause["asks"] is not None):
        raise _EnglishUnsupported("only a command or a yes or no question asked with a modal is polite")
    if modal is not None:
        first = modal
        rest = {"simple": verb["base"], "progressive": "be " + verb["present_participle"], "perfect": "have " + verb["past_participle"], "perfect_progressive": "have been " + verb["present_participle"]}[aspect]
    elif aspect == "simple":
        if verb["base"] == "be": first, rest = be, ""
        elif negative or question: first, rest = do, verb["base"]
        else: first, rest = verb["past"] if past else verb["third_person_singular"] if third else verb["base"], ""
    elif aspect == "progressive": first, rest = be, verb["present_participle"]
    elif aspect == "perfect": first, rest = have, verb["past_participle"]
    else: first, rest = have, "been " + verb["present_participle"]
    if negative and style == "contracted":
        first = _english_contract(first)
        if first is None: raise _EnglishUnsupported("unsupported negation contraction")
        start = first + " " + subject["text"] if question else subject["text"] + " " + first
    elif negative:
        start = first + " " + subject["text"] + " not" if question else subject["text"] + (" cannot" if first == "can" else " " + first + " not")
    else: start = first + " " + subject["text"] if question else subject["text"] + " " + first
    return " ".join(part for part in [clause["asks"], start, "please" if clause["polite"] else None, rest, predicate.get("complement")] if part)

def _english_render(sentence, options, fragment=False):
    main = _english_render_clause(sentence["clause"], options["negation"])
    condition = sentence.get("condition")
    if condition is not None:
        condition = _english_render_clause(condition, options["negation"])
        body = ("if " if fragment else "If ") + condition + ", " + main if options["condition_position"] == "before" else (main if fragment else _english_start(main)) + " if " + condition
    else: body = main if fragment else _english_start(main)
    return body if fragment else body + ("?" if sentence["clause"]["form"] == "question" else ".")

def _english_safe_word(word):
    return bool(word) and all(c.isalnum() or c in "_-" for c in word) and any(c.isalnum() for c in word) and word.lower() not in ["if", "when", "unless", "because", "although", "while", "that", "whether", "who", "whom", "whose", "which", "where", "as", "or", "and", "but", "not", "no", "never", "neither", "nor", "only", "just", "merely", "except", "rather", "instead", "so"]

def _english_determiner(word):
    return word in ["the", "a", "an", "this", "that", "these", "those", "my", "your", "our", "their", "his", "her", "its"]

def _english_auxiliary(word):
    return word in ["can", "could", "may", "might", "must", "should", "will", "would", "do", "does", "did", "am", "is", "are", "was", "were", "have", "has", "had"]

def _english_analyze_subject(words):
    if not words: return False
    if words[0].lower() in ["i", "you", "he", "she", "it", "we", "they"]: return len(words) == 1
    if _english_determiner(words[0].lower()):
        return len(words) >= 2 and all(_english_safe_word(w) and not _english_determiner(w.lower()) and not _english_auxiliary(w.lower()) and w.lower() not in ["i", "you", "he", "she", "it", "we", "they", "to"] for w in words[1:])
    if len(words) == 1 and _english_safe_word(words[0]) and any(c.isalpha() for c in words[0]) and ("_" in words[0] or any(c in "0123456789" for c in words[0])): return True
    return len(words) <= 3 and all(_english_safe_word(w) and w[0].isupper() and not _english_auxiliary(w.lower()) for w in words)

def _english_agrees(auxiliary, words):
    if len(words) != 1: return True
    allowed = {"i": ["am", "was", "do", "have"], "you": ["are", "were", "do", "have"], "we": ["are", "were", "do", "have"], "they": ["are", "were", "do", "have"], "he": ["is", "was", "does", "has"], "she": ["is", "was", "does", "has"], "it": ["is", "was", "does", "has"]}.get(words[0].lower())
    return allowed is None or auxiliary not in ["am", "is", "are", "was", "were", "do", "does", "have", "has"] or auxiliary in allowed

def _english_be_complement(words):
    if not words: return False
    if any(words[0] in [v["present_participle"], v["past_participle"]] for v in _EnglishData.data["verbs"].values()): return True
    if _english_determiner(words[0]) or words[0] in ["in", "on", "at", "near", "under", "above", "outside", "inside", "with", "without"]: return len(words) > 1
    return words[0] in ["ready", "late", "early", "available", "unavailable", "hungry", "thirsty", "open", "closed", "complete", "correct", "incorrect", "certain", "safe", "sure", "possible", "impossible", "necessary", "happy", "sad", "tired", "well", "ill", "here", "there", "alone", "able", "unable", "busy", "free", "valid", "invalid", "empty", "full", "active", "inactive", "online", "offline", "clear", "wrong", "right"]

def _english_perfect(words):
    return bool(words) and (_english_be_complement(words[1:]) if words[0] == "been" else any(words[0] == v["past_participle"] for v in _EnglishData.data["verbs"].values()))

def _english_base(words):
    if not words: return False
    if words[0] == "have" and len(words) > 1 and words[1] == "to": return len(words) > 2 and words[2] in _EnglishData.data["verbs"]
    return words[0] in _EnglishData.data["verbs"]

def _english_predicate(auxiliary, words):
    if not words or not all(_english_safe_word(w) for w in words): return False
    if auxiliary in ["do", "does", "did"]: return _english_base(words)
    if auxiliary in ["am", "is", "are", "was", "were"]: return _english_be_complement(words)
    if auxiliary in ["have", "has", "had"]: return _english_perfect(words)
    if words[0] == "be": return _english_be_complement(words[1:])
    if words[0] == "have" and len(words) > 1 and (words[1] == "been" or any(words[1] == v["past_participle"] for v in _EnglishData.data["verbs"].values())): return _english_perfect(words[1:])
    return _english_base(words)

def _english_analyze(text):
    trimmed = text.strip(_english_space)
    if not trimmed.endswith((".", "?")): return None
    body, question = trimmed[:-1], trimmed[-1] == "?"
    if any((ord(c) < 32 and c != "\t") or 127 <= ord(c) <= 159 or c in "\u2028\u2029.?!" for c in body): return None
    matches = list(_english_re.finditer("[^" + _english_space_pattern[1:-1] + "]+", body))
    words = [m.group() for m in matches]
    if question:
        if not words or not _english_auxiliary(words[0].lower()): return None
        found = sum(_english_analyze_subject(words[1:end]) and _english_agrees(words[0].lower(), words[1:end]) and _english_predicate(words[0].lower(), words[end:]) for end in range(2, min(len(words), 7)))
        return {"edit": None} if found == 1 else None
    found = None
    for index in range(1, min(len(words), 6)):
        if not _english_analyze_subject(words[:index]): continue
        word, edit, start = words[index], None, index + 1
        expansion = next((row for row in _EnglishData.data["negations"] if word in row[2:]), None)
        if expansion is not None:
            auxiliary = expansion[0]
            edit = (matches[index].start(), matches[index].end(), expansion[1])
        elif word == "cannot": auxiliary, edit = "can", (matches[index].start(), matches[index].end(), "can't")
        elif _english_auxiliary(word):
            auxiliary = word
            if start < len(words) and words[start] == "not":
                if word == "can": continue
                contracted = _english_contract(word)
                if contracted is not None: edit = (matches[index].start(), matches[start].end(), contracted)
                start += 1
        else: continue
        if _english_agrees(auxiliary, words[:index]) and _english_predicate(auxiliary, words[start:]):
            if found is not None: return None
            if edit is not None:
                offset = len(text) - len(text.lstrip(_english_space))
                edit = (edit[0] + offset, edit[1] + offset, edit[2])
            found = {"edit": edit}
    return found if found is not None else {"edit": None} if _english_lexical(words) else None

def _english_vary(value, options, random):
    if type(options) is dict and any(k not in ["negation", "condition_order", "rendering"] for k in options): return _english_style(value, options, random)
    options = _english_object(options, ["negation", "condition_order", "rendering"], {"negation": True, "condition_order": True, "rendering": {}})
    if type(options["negation"]) is not bool or type(options["condition_order"]) is not bool: raise ValueError("variation controls must be booleans")
    rendering = _english_render_options(options["rendering"])
    if type(value) is str:
        alternatives = _english_text_alternatives(value, options)
        return ([value] + alternatives)[min(len(alternatives), int(random() * (len(alternatives) + 1)))] if alternatives else value
    sentence = _english_sentence(value)
    original = _english_render(sentence, rendering)
    alternatives = [original]
    negative = sentence["clause"]["polarity"] == "negative" or sentence.get("condition") is not None and sentence["condition"]["polarity"] == "negative"
    negative_question = sentence["clause"]["form"] == "question" and sentence["clause"]["polarity"] == "negative"
    if options["negation"] and negative and not negative_question:
        candidate = dict(rendering, negation="contracted" if rendering["negation"] == "expanded" else "expanded")
        try: alternatives.append(_english_render(sentence, candidate))
        except _EnglishUnsupported: pass
    if options["condition_order"] and sentence.get("condition") is not None:
        alternatives.append(_english_render(sentence, dict(rendering, condition_position="after" if rendering["condition_position"] == "before" else "before")))
    return alternatives[min(len(alternatives) - 1, int(random() * len(alternatives)))] if len(alternatives) > 1 else original

def _english_locale(value):
    return _english_enum(value, ["en-US", "en-GB", "en-CA", "en-AU", "en-IN"])

def _english_number(value, options):
    options = _english_object(options, ["locale", "grouping", "fraction_digits"], {"locale": "en-US", "grouping": True, "fraction_digits": None})
    locale = _english_locale(options["locale"])
    precision = options["fraction_digits"]
    if type(options["grouping"]) is not bool or precision is not None and (type(precision) not in [int, float] or not _english_math.isfinite(precision) or precision != int(precision) or not 0 <= precision <= 9): raise ValueError("invalid number options")
    if precision is not None: precision = int(precision)
    if type(value) in [int, float]:
        if not _english_math.isfinite(value): raise ValueError("invalid number")
        value = str(value)
    value = _english_string(value)
    match = _english_re.fullmatch(r"([+-]?)([0-9]+)(?:\.([0-9]+))?(?:[eE]([+-]?[0-9]+))?", value)
    if match is None or len(value) > 4096: raise ValueError("invalid decimal")
    sign, integer, fraction, exponent = match.groups()
    fraction, exponent = fraction or "", int(exponent or "0")
    if abs(exponent) > 4096: raise ValueError("decimal expansion too large")
    digits = integer + fraction
    point = len(integer) + exponent
    if point <= 0 and 1 - point + len(digits) > 4096 or point >= len(digits) and point > 4096: raise ValueError("decimal expansion too large")
    if point < 0: digits, point = "0" * -point + digits, 0
    if point > len(digits): digits += "0" * (point - len(digits))
    integer, fraction = (digits[:point].lstrip("0") or "0"), digits[point:]
    if len(integer) + len(fraction) > 4096: raise ValueError("decimal expansion too large")
    if precision is None: fraction = fraction.rstrip("0")
    else:
        round_up = len(fraction) > precision and fraction[precision] >= "5"
        fraction = (fraction + "0" * precision)[:precision]
        if round_up:
            combined = list(integer + fraction)
            index = len(combined) - 1
            while index >= 0 and combined[index] == "9": combined[index], index = "0", index - 1
            if index >= 0: combined[index] = str(int(combined[index]) + 1)
            else: combined.insert(0, "1")
            combined = "".join(combined)
            integer = combined[:-precision] if precision else combined
            fraction = combined[-precision:] if precision else ""
    negative = sign == "-" and any(c != "0" for c in integer + fraction)
    if options["grouping"]:
        parts, width = [], 3
        while integer:
            parts.append(integer[-width:]); integer = integer[:-width]
            if locale == "en-IN": width = 2
        integer = ",".join(reversed(parts))
    return ("-" if negative else "") + integer + ("." + fraction if fraction else "")

def _english_date(value, options):
    options = _english_object(options, ["locale", "style"], {"locale": "en-US", "style": "long"})
    locale, style = _english_locale(options["locale"]), _english_enum(options["style"], ["short", "long"])
    value = _english_string(value)
    if _english_re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", value) is None: raise ValueError("invalid date")
    year, month, day = map(int, value.split("-"))
    leap = year % 4 == 0 and (year % 100 != 0 or year % 400 == 0)
    days = [31, 29 if leap else 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
    if not 1 <= year <= 9999 or not 1 <= month <= 12 or not 1 <= day <= days[month - 1]: raise ValueError("invalid date")
    if style == "short":
        if locale == "en-CA": return value
        return f"{month:02d}/{day:02d}/{year:04d}" if locale == "en-US" else f"{day:02d}/{month:02d}/{year:04d}"
    name = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"][month - 1]
    return f"{name} {day}, {year}" if locale in ["en-US", "en-CA"] else f"{day} {name} {year}"

def _english_time(value, options):
    options = _english_object(options, ["locale", "hour_cycle", "seconds"], {"locale": "en-US", "hour_cycle": None, "seconds": False})
    locale = _english_locale(options["locale"])
    cycle = ("h24" if locale == "en-GB" else "h12") if options["hour_cycle"] is None else _english_enum(options["hour_cycle"], ["h12", "h24"])
    if type(options["seconds"]) is not bool: raise ValueError("seconds must be boolean")
    value = _english_string(value)
    if _english_re.fullmatch(r"[0-9]{2}:[0-9]{2}(?::[0-9]{2})?", value) is None: raise ValueError("invalid time")
    parts = list(map(int, value.split(":")))
    hour, minute, second = parts[0], parts[1], parts[2] if len(parts) == 3 else 0
    if hour > 23 or minute > 59 or second > 59: raise ValueError("invalid time")
    result = f"{hour:02d}:{minute:02d}" if cycle == "h24" else f"{hour % 12 or 12}:{minute:02d}"
    if options["seconds"]: result += f":{second:02d}"
    if cycle == "h12": result += " AM" if hour < 12 else " PM"
    return result

def _language_english(operation, args, random):
    arities = {"realize": (1, 2), "vary": (1, 3), "combine": (2, 3), "format_number": (1, 2), "format_date": (1, 2), "format_time": (1, 2)}
    if operation not in arities or type(args) is not list or not arities[operation][0] <= len(args) <= arities[operation][1]: raise ValueError("invalid English call")
    if operation == "realize": return _english_render(_english_sentence(args[0]), _english_render_options(args[1] if len(args) > 1 else {}))
    if operation == "vary":
        if len(args) > 2:
            draws = iter(_english_array(args[2]))
            random = lambda: next(draws, 0.5)
        return _english_vary(args[0], args[1] if len(args) > 1 else {}, random)
    if operation == "combine":
        sentences = [_english_sentence(value) for value in _english_array(args[0])]
        relation = _english_enum(args[1], ["and", "but", "or", "because"])
        options = _english_render_options(args[2] if len(args) > 2 else {})
        if len(sentences) < 2 or relation == "because" and len(sentences) != 2 or any(sentence["clause"]["form"] != "statement" or sentence.get("condition") is not None for sentence in sentences): raise ValueError("invalid proposition combination")
        if relation == "because": return "Because " + _english_render(sentences[1], options, True) + ", " + _english_render(sentences[0], options, True) + "."
        separator = ", " + relation + " "
        return _english_render(sentences[0], options)[:-1] + separator + separator.join(_english_render(sentence, options, True) for sentence in sentences[1:]) + "."
    if operation == "format_number": return _english_number(args[0], args[1] if len(args) > 1 else {})
    if operation == "format_date": return _english_date(args[0], args[1] if len(args) > 1 else {})
    return _english_time(args[0], args[1] if len(args) > 1 else {})

def _english_lexical(words):
    found = 0
    for index in range(1, min(len(words), 6)):
        if not _english_analyze_subject(words[:index]) or not all(_english_safe_word(word) for word in words[index:]): continue
        pronoun = words[0].lower() if index == 1 else None
        valid = False
        for verb in _EnglishData.data["verbs"].values():
            if verb["base"] == "be": continue
            forms = [verb["past"]]
            forms += [verb["third_person_singular"]] if pronoun in ["he", "she", "it"] else [verb["base"]] if pronoun in ["i", "you", "we", "they"] else [verb["base"], verb["third_person_singular"]]
            if words[index] in forms: valid = True
        found += int(valid)
    return found == 1

def _english_initial_case(text, question, upper):
    first, _, tail = text.partition(" ")
    lower = first.lower()
    pronoun = lower in ["you", "we", "they", "he", "she", "it"]
    determiner = _english_determiner(lower) and bool(tail) and tail[0].islower()
    auxiliary = question and _english_auxiliary(lower)
    if not (pronoun or determiner or auxiliary) or not first.isascii() or not first: return text
    return (text[0].upper() if upper else text[0].lower()) + text[1:]

def _english_text_alternatives(text, options):
    if not options["negation"] and not options["condition_order"]: return []
    edits, reordered = [], None
    trimmed, leading, trailing = text.strip(_english_space), len(text) - len(text.lstrip(_english_space)), len(text.rstrip(_english_space))
    conditional = None
    if trimmed.endswith((".", "?")):
        body, punctuation = trimmed[:-1], trimmed[-1]
        if not any(ord(c) < 32 or 127 <= ord(c) <= 159 or c in "\u2028\u2029.?!" for c in body):
            if body.startswith(("If ", "if ")) and ", " in body[3:]:
                condition, main = body[3:].split(", ", 1)
                if condition and main and "," not in main: conditional = (condition, main, leading + 3, leading + 3 + len(condition) + 2, punctuation, True)
            elif " if " in body:
                main, condition = body.split(" if ", 1)
                if condition and main and "," not in condition and "," not in main: conditional = (condition, main, leading + len(main) + 4, leading, punctuation, False)
    if conditional is not None:
        condition, main, condition_offset, main_offset, punctuation, before = conditional
        for clause, ending, offset in [(condition, ".", condition_offset), (main, punctuation, main_offset)]:
            analysis = _english_analyze(clause + ending)
            if analysis is None: return []
            if analysis["edit"] is not None:
                start, end, replacement = analysis["edit"]
                edits.append((offset + start, offset + end, replacement))
        if options["condition_order"]:
            main = _english_initial_case(main, punctuation == "?", before)
            changed = main + " if " + condition + punctuation if before else "If " + condition + ", " + main + punctuation
            reordered = text[:leading] + changed + text[trailing:]
    else:
        segments = list(_english_re.finditer(r"[^.?]*(?:\?" + _english_space_pattern + r"*|\.(?:" + _english_space_pattern + r"+|$))", text))
        if not segments or "".join(segment.group() for segment in segments) != text: return []
        for index, segment in enumerate(segments):
            if index and segments[index - 1].group().rstrip(_english_space).endswith(".") and segment.group()[0].islower() and not any(c in segments[index - 1].group() for c in "\n\r\u0085\u2028\u2029"): return []
            analysis = _english_analyze(segment.group())
            if analysis is None: return []
            if analysis["edit"] is not None:
                start, end, replacement = analysis["edit"]
                edits.append((segment.start() + start, segment.start() + end, replacement))
    edits.sort()
    alternatives = []
    if options["negation"]:
        for contracts in [False, True]:
            changed = text
            for start, end, replacement in reversed(edits):
                target_contracts = not any(row[1] == replacement for row in _EnglishData.data["negations"])
                if target_contracts == contracts: changed = changed[:start] + replacement + changed[end:]
            if changed != text and changed not in alternatives: alternatives.append(changed)
    if reordered is not None and reordered != text and reordered not in alternatives: alternatives.append(reordered)
    return alternatives

def _english_ascii_lower(text):
    return text.translate(str.maketrans("ABCDEFGHIJKLMNOPQRSTUVWXYZ", "abcdefghijklmnopqrstuvwxyz"))

def _english_style_options(options):
    data = _EnglishData.data['styles']
    options = _english_object(options, list(data['defaults']))
    style = options.get('style')
    if style is not None: _english_enum(style, list(data['presets']))
    result = dict(data['presets'][style] if style is not None else data['defaults'])
    optional = ['style', 'negation', 'condition_order', 'contractions', 'shorthand', 'casual', 'slang', 'reductions', 'fragments', 'warmth', 'soften_requests', 'punctuation', 'casing']
    result.update({k:v for k,v in options.items() if v is not None or k not in optional})
    for key in optional[1:-2]:
        if type(result[key]) is not bool: raise ValueError('style controls must be booleans')
    _english_enum(result['punctuation'], ['preserve', 'omit_period', 'exclamation', 'expressive'])
    _english_enum(result['casing'], ['preserve', 'lowercase'])
    result['rendering'] = _english_render_options(result['rendering'])
    result['typos'] = _english_object(result['typos'], ['probability', 'max_errors', 'kinds'], data['defaults']['typos'])
    for value in [result['probability'], result['typos']['probability']]:
        if type(value) not in [int, float] or not 0 <= value <= 1: raise ValueError('invalid style probability')
    for value in [result['max_changes'], result['typos']['max_errors']]:
        if type(value) not in [int, float] or not 0 <= value <= 16 or value != int(value): raise ValueError('invalid style budget')
    for kind in _english_array(result['typos']['kinds']): _english_enum(kind, ['common', 'omission', 'transposition', 'repetition'])
    result['protected'] = list(_english_array(result['protected']))
    if any(not _english_string(term) for term in result['protected']): raise ValueError('empty protected term')
    alternatives = []
    for family in _english_array(result['alternatives']):
        family = _english_object(family, ['from', 'to'])
        if not _english_string(family.get('from')).strip(_english_space) or not _english_array(family.get('to')) or any(not _english_string(value).strip(_english_space) for value in family['to']): raise ValueError('empty phrase alternatives')
        alternatives.append(family)
    result['alternatives'] = alternatives
    return result

def _english_style_protected(text, terms):
    ranges = []
    for term in terms:
        ranges.extend((m.start(), m.end()) for m in _english_re.finditer(_english_re.escape(term), text))
    quoted = None
    for i, char in enumerate(text):
        if quoted is not None:
            if char == quoted[1]: ranges.append((quoted[0], i+1)); quoted = None
        elif char in ['"', '`', '“', '‘'] or char == "'" and (i == 0 or not text[i-1].isalnum()):
            quoted = (i, {'“':'”', '‘':'’'}.get(char, char))
    if quoted is not None: ranges.append((quoted[0], len(text)))
    for match in _english_re.finditer('[^' + _english_space_pattern[1:-1] + ']+', text):
        core = match.group().rstrip('.,!?;)]')
        if any(c.isnumeric() or c in '@/\\_-:.={}' for c in core): ranges.append((match.start(), match.start()+len(core)))
    return ranges

def _english_style_case(source, replacement):
    return replacement[:1].upper() + replacement[1:] if source[:1].isupper() and replacement and ord(replacement[0]) < 128 else replacement

def _english_style_boundary(text, start, end):
    def word(c): return ord(c) > 127 or c.isalnum() or c in "_'’-"
    return (start == 0 or not word(text[start-1])) and (end == len(text) or not word(text[end]))

def _english_style_start(text, start):
    before = text[:start].rstrip(_english_space)
    return not before or before[-1] in '.!?\n'

def _english_style_candidates(text, options):
    data = _EnglishData.data['styles']
    protected = _english_style_protected(text, options['protected'])
    terms = options['protected']
    cased = _english_style_protected(text, [term for term in terms if _english_ascii_lower(term[:1]) + term[1:] == term or _english_ascii_lower(term[:1]) + term[1:] not in terms])
    edits = []
    def push(rule, start, end, replacement, stage):
        if text[start:end] != replacement and not any(start < b and a < end for a,b in (cased if rule == 'casing:lowercase' else protected)):
            edit = {'rule':rule, 'start':start, 'end':end, 'replacement':replacement, 'stage':stage}
            if edit not in edits: edits.append(edit)
    lower = _english_ascii_lower(text)
    for rule in data['rules']:
        if not options[rule['category']]: continue
        for match in _english_re.finditer(_english_re.escape(_english_ascii_lower(rule['from'])), lower):
            start, stop = match.span()
            source = text[start:stop]
            if source not in [rule['from'], _english_style_case('A', rule['from']), _english_ascii_lower(rule['from'])]: continue
            initial = _english_style_start(text, start)
            if not rule['from'].endswith(' ') and not _english_style_boundary(text, start, stop): continue
            if rule['from'].endswith(' ') and not initial: continue
            tail = text[stop:]
            end = next((i for i,c in enumerate(tail) if c in '.?!\n'), len(tail))
            body = tail[:end]
            words = _english_re.findall('[^' + _english_space_pattern[1:-1] + ']+', body)
            full = not tail.strip(_english_space) or tail.startswith(('.', '!', '?'))
            guard = rule['guard']
            valid = False
            if guard == 'phrase': valid = True
            elif guard == 'initial': valid = initial
            elif guard == 'opening': valid = initial and (full or tail.startswith(','))
            elif guard == 'full': valid = initial and full
            elif guard == 'base': valid = initial and _english_predicate('will', words) and not any(w in ['if','whether'] for w in words) and (not rule['from'].endswith('going to') or not words or words[0] not in ['work','school','college','church','bed','sleep','shop','practice'])
            elif guard == 'progressive': valid = initial and _english_predicate('am', words) and tail[end:end+1] != '?' and bool(tail) and tail[0] in 'abcdefghijklmnopqrstuvwxyz' and bool(words) and any(words[0] == v['present_participle'] for v in _EnglishData.data['verbs'].values()) and not any(w in ['not','if','and','but','or','because'] for w in words)
            elif guard == 'request': valid = initial and bool(words) and tail[end:end+1] == '.' and not any(c in body for c in ',;:') and not any(w in ['if','and','or','not'] for w in words)
            elif guard.startswith('aux:'): valid = initial and _english_predicate(guard[4:], words)
            if not valid: continue
            replacement = _english_style_case(source, rule['to'])
            if guard == 'progressive': replacement = text[stop:stop+1].upper(); stop += 1
            if guard == 'request': replacement += body + '?'; stop += end + 1
            push(rule['id'], start, stop, replacement, rule['stage'])
    if options['negation']:
        for match in _english_re.finditer(r'[^.?!\n]*[.?!\n]|[^.?!\n]+$', text):
            sentence = match.group()
            analysis = _english_analyze(sentence)
            if analysis is not None and analysis['edit'] is not None:
                a,b,replacement = analysis['edit']
                if "'" in replacement: push('negation:contract', match.start()+a, match.start()+b, replacement, 0)
    if options['condition_order']:
        for alternative in _english_text_alternatives(text, {'negation':False, 'condition_order':True}): push('condition:order', 0, len(text), alternative, 0)
    for index, family in enumerate(options['alternatives']):
        for match in _english_re.finditer(_english_re.escape(family['from']), text):
            start, end = match.span()
            if _english_style_boundary(text, start, end):
                for choice, replacement in enumerate(family['to']): push(f'authored:{index}:{choice}', start, end, replacement, 1)
    end = len(text.rstrip(_english_space))
    if end:
        mark, before = text[end-1:end], text[:end-1]
        words = _english_re.findall('[^' + _english_space_pattern[1:-1] + ']+', before)
        last = words[-1] if words else ''
        terminal = mark == '.' and bool(last) and '.' not in last and _english_ascii_lower(last) not in data['abbreviations']
        punctuation = options['punctuation']
        if punctuation == 'omit_period' and terminal: push('punctuation:omit_period', end-1, end, '', 3)
        elif punctuation == 'exclamation' and terminal: push('punctuation:exclamation', end-1, end, '!', 3)
        elif punctuation == 'expressive' and (terminal or mark == '!' and not before.endswith('!')): push('punctuation:expressive', end-1, end, '!!', 3)
    if options['casing'] == 'lowercase' and options.get('realized'):
        previous = ''
        for match in _english_re.finditer('[^' + _english_space_pattern[1:-1] + ']+', text):
            core = match.group().rstrip('.,!?;)]')
            ordinary = 'A' <= core[:1] <= 'Z' and all('a' <= c <= 'z' for c in core[1:])
            abbreviated = previous.endswith('.') and _english_ascii_lower(previous[:-1]) in data['abbreviations']
            if ordinary and not abbreviated and _english_style_start(text, match.start()): push('casing:lowercase', match.start(), match.start()+len(core), _english_ascii_lower(core), 3)
            previous = match.group()
    if options['casing'] == 'lowercase':
        for pronoun in data['contractions']:
            for match in _english_re.finditer(_english_re.escape(pronoun), text):
                if _english_style_boundary(text, *match.span()): push('casing:lowercase', match.start(), match.end(), _english_ascii_lower(pronoun), 3)
    for match in _english_re.finditer(r'[A-Za-z]+', text):
        start,end = match.span()
        word, lower = match.group(), _english_ascii_lower(match.group())
        if lower not in data['words'] and lower not in data['case_words'] or not _english_style_boundary(text, start, end): continue
        if options['casing'] == 'lowercase': push('casing:lowercase', start, end, lower, 3)
        if lower not in data['words'] or word == 'could' or len(word) < 5 or word != lower or options['typos']['probability'] == 0: continue
        for kind in options['typos']['kinds']:
            replacement = None
            if kind == 'common': replacement = next((b for a,b in data['typos'] if a == word), None)
            elif kind == 'omission': replacement = word[:2] + word[3:]
            elif kind == 'transposition' and word[1] != word[2]: replacement = word[:1] + word[2] + word[1] + word[3:]
            elif kind == 'repetition': replacement = word[:2] + word[1] + word[2:]
            if replacement is not None and replacement not in data['words'] and not any(replacement in v.values() for v in _EnglishData.data['verbs'].values()): push('typo:'+kind, start, end, replacement, 4)
    return sorted(edits, key=lambda e:(e['stage'],e['start'],e['rule'],e['replacement']))

def _english_style(value, options, random, details=False):
    options = _english_style_options(options)
    if type(value) is str: text = value
    else:
        sentence = _english_sentence(value)
        text = _english_render(sentence, options['rendering'])
        options['realized'] = True
        for clause in [sentence['clause']] + ([sentence['condition']] if sentence.get('condition') is not None else []):
            subject = clause['subject']['text']
            if _english_ascii_lower(subject) not in ['i','you','he','she','it','we','they']:
                options['protected'] += [subject, _english_style_case('A', subject)]
    budget, edits, gate = int(options['max_changes']), [], None
    for stage in range(5 if budget else 0):
        if budget == 0 and stage != 3: continue
        candidates = [e for e in _english_style_candidates(text, options) if e['stage'] == stage]
        if not candidates: continue
        limit = len(candidates) if stage == 3 else budget
        if stage < 4:
            if gate is None: gate = options['probability'] == 1 or options['probability'] > 0 and random() < options['probability']
            if not gate: continue
        else:
            limit = min(budget, int(options['typos']['max_errors']))
            probability = options['typos']['probability']
            if limit == 0 or probability == 0 or probability < 1 and random() >= probability: continue
        for _ in range(limit):
            if not candidates: break
            index = 0 if stage == 3 or len(candidates) == 1 else min(len(candidates)-1, int(random()*len(candidates)))
            edit = candidates.pop(index)
            start,end,replacement = edit['start'],edit['end'],edit['replacement']
            candidates = [e for e in candidates if not (start < e['end'] and e['start'] < end)]
            difference = len(replacement) - (end-start)
            for other in candidates:
                if other['start'] >= end: other['start'] += difference; other['end'] += difference
            edits.append({'rule':edit['rule'],'range':{'start':len(text[:start].encode('utf-8')),'end':len(text[:end].encode('utf-8'))},'replacement':replacement,'stage':edit['stage']})
            text = text[:start] + replacement + text[end:]
            if stage != 3: budget -= 1
    return {'text':text,'edits':edits} if details else text

"#;

const TS_ENGLISH: &str = r#"const _englishSpace = "[\\u0009-\\u000d\\u0020\\u0085\\u00a0\\u1680\\u2000-\\u200a\\u2028\\u2029\\u202f\\u205f\\u3000]";
const _englishLeadingSpace = new RegExp("^" + _englishSpace + "+", "u");
const _englishTrailingSpace = new RegExp(_englishSpace + "+$", "u");
function _englishTrimStart(text: string): string { return text.replace(_englishLeadingSpace, ""); }
function _englishTrimEnd(text: string): string { return text.replace(_englishTrailingSpace, ""); }
function _englishTrim(text: string): string { return _englishTrimEnd(_englishTrimStart(text)); }

function _englishObject(value: any, fields: string[], defaults: any = {}): any {
    if (value === null || typeof value !== "object" || Array.isArray(value) || Object.keys(value).some(key => !fields.includes(key))) throw new Error("invalid English object fields");
    return {...defaults, ...value};
}
function _englishEnum(value: any, choices: string[]): string {
    if (typeof value !== "string" || !choices.includes(value)) throw new Error("invalid English option");
    return value;
}
function _englishString(value: any): string {
    if (typeof value !== "string") throw new Error("expected English string");
    return value;
}
function _englishArray(value: any): any[] {
    if (!Array.isArray(value)) throw new Error("expected English array");
    return value;
}
function _englishFragment(value: any): string {
    value = _englishString(value);
    if (!value || _englishTrim(value) !== value || /[\x00-\x1f\x7f-\x9f?!;,\u2028\u2029]/u.test(value) || value.endsWith(".") || new RegExp("\\." + _englishSpace, "u").test(value)) throw new Error("invalid English fragment");
    return value;
}
function _englishSubject(value: any): any {
    value = _englishObject(value, ["text", "person", "number"], {person: "third", number: "singular"});
    const text = _englishFragment(value.text), person = _englishEnum(value.person, ["first", "second", "third"]), number = _englishEnum(value.number, ["singular", "plural"]);
    const expectedForms: any = ({I: ["first", "singular"], we: ["first", "plural"], We: ["first", "plural"], he: ["third", "singular"], He: ["third", "singular"], she: ["third", "singular"], She: ["third", "singular"], it: ["third", "singular"], It: ["third", "singular"], they: ["third", "plural"], They: ["third", "plural"]} as any);
    const expected = Object.hasOwn(expectedForms, text) ? expectedForms[text] : undefined;
    if (expected && (expected[0] !== person || expected[1] !== number) || ["you", "You"].includes(text) && person !== "second") throw new Error("pronoun agreement mismatch");
    return value;
}
function _englishVerb(value: any): any {
    if (typeof value === "string") {
        if (!Object.hasOwn(_englishData.verbs, value)) throw new Error(`unknown English verb "${value}", supply its five explicit forms`);
        return _englishData.verbs[value];
    }
    const fields = ["base", "third_person_singular", "past", "past_participle", "present_participle"];
    value = _englishObject(value, fields);
    if (fields.some(key => typeof value[key] !== "string" || !/^[a-z]+(?![\s\S])/.test(value[key]))) throw new Error("invalid English verb forms");
    if (value.base === "be" && fields.some(key => value[key] !== _englishData.verbs.be[key])) throw new Error("invalid forms of be");
    return value;
}
function _englishClause(value: any, condition = false): any {
    const fields = ["subject", "predicate", "polarity", "tense", "aspect", ...(condition ? [] : ["modal", "form", "asks", "polite"])];
    const clause = _englishObject(value, fields, {polarity: "positive", tense: "present", aspect: "simple"});
    clause.subject = _englishSubject(clause.subject);
    const predicate = _englishObject(clause.predicate, ["verb", "complement"]);
    predicate.verb = _englishVerb(predicate.verb);
    if (predicate.complement != null) _englishFragment(predicate.complement);
    clause.predicate = predicate;
    _englishEnum(clause.polarity, ["positive", "negative"]);
    _englishEnum(clause.tense, ["present", "past", "future"]);
    _englishEnum(clause.aspect, ["simple", "progressive", "perfect", "perfect_progressive"]);
    clause.form = condition ? "statement" : _englishEnum(clause.form === undefined ? "statement" : clause.form, ["statement", "question", "command"]);
    clause.asks = condition ? null : clause.asks ?? null;
    if (clause.asks !== null) _englishEnum(clause.asks, ["how", "when", "where", "why"]);
    clause.polite = condition ? null : clause.polite ?? null;
    if (clause.polite !== null && typeof clause.polite !== "boolean") throw new Error("polite must be a boolean");
    clause.modal = condition ? null : clause.modal ?? null;
    if (clause.modal !== null) {
        _englishEnum(clause.modal, ["can", "could", "may", "might", "must", "should", "will", "would"]);
        if (clause.tense !== "present") throw new Error("modal clauses require present tense");
    }
    return clause;
}
function _englishSentence(value: any): any {
    const sentence = _englishObject(value, ["clause", "condition"]);
    sentence.clause = _englishClause(sentence.clause);
    if (sentence.condition != null) sentence.condition = _englishClause(sentence.condition, true);
    return sentence;
}
function _englishRenderOptions(value: any): any {
    const options = _englishObject(value, ["negation", "condition_position"], {negation: "expanded", condition_position: "before"});
    _englishEnum(options.negation, ["expanded", "contracted"]);
    _englishEnum(options.condition_position, ["before", "after"]);
    return options;
}
class _EnglishUnsupported extends Error {}
function _englishContract(auxiliary: string): string | undefined {
    return _englishData.negations.find((row: string[]) => row[0] === auxiliary)?.[2];
}
function _englishStart(text: string): string {
    return /^[a-z][a-z'-]*$/.test(text.split(" ")[0]) ? text[0].toUpperCase() + text.slice(1) : text;
}
function _englishRenderClause(clause: any, style: string): string {
    const subject = clause.subject, predicate = clause.predicate, verb = predicate.verb;
    const third = subject.person === "third" && subject.number === "singular", past = clause.tense === "past";
    const be = past ? (["first", "third"].includes(subject.person) && subject.number === "singular" ? "was" : "were") : subject.person === "first" && subject.number === "singular" ? "am" : third ? "is" : "are";
    const have = past ? "had" : third ? "has" : "have", doWord = past ? "did" : third ? "does" : "do";
    const modal = clause.modal ?? (clause.tense === "future" ? "will" : null), aspect = clause.aspect;
    const negative = clause.polarity === "negative", question = clause.form === "question";
    if (clause.asks !== null && !question) throw new _EnglishUnsupported("only a question asks how, when, where or why");
    if (clause.form === "command") {
        if (subject.person !== "second") throw new _EnglishUnsupported("a command is said to the second person");
        if (clause.modal !== null || clause.tense !== "present" || aspect !== "simple") throw new _EnglishUnsupported("a command takes no modal and is in the simple present");
        return [clause.polite ? "please" : null, negative ? (style === "contracted" ? "don't" : "do not") : null, verb.base, predicate.complement].filter(Boolean).join(" ");
    }
    if (clause.polite && (!question || modal === null || clause.asks !== null)) throw new _EnglishUnsupported("only a command or a yes or no question asked with a modal is polite");
    let first: string, rest: string;
    if (modal !== null) {
        first = modal;
        rest = ({simple: verb.base, progressive: "be " + verb.present_participle, perfect: "have " + verb.past_participle, perfect_progressive: "have been " + verb.present_participle} as any)[aspect];
    } else if (aspect === "simple") {
        if (verb.base === "be") [first, rest] = [be, ""];
        else if (negative || question) [first, rest] = [doWord, verb.base];
        else [first, rest] = [past ? verb.past : third ? verb.third_person_singular : verb.base, ""];
    } else if (aspect === "progressive") [first, rest] = [be, verb.present_participle];
    else if (aspect === "perfect") [first, rest] = [have, verb.past_participle];
    else [first, rest] = [have, "been " + verb.present_participle];
    let start: string;
    if (negative && style === "contracted") {
        const contracted = _englishContract(first);
        if (contracted === undefined) throw new _EnglishUnsupported("unsupported negation contraction");
        start = question ? contracted + " " + subject.text : subject.text + " " + contracted;
    } else if (negative) start = question ? first + " " + subject.text + " not" : subject.text + (first === "can" ? " cannot" : " " + first + " not");
    else start = question ? first + " " + subject.text : subject.text + " " + first;
    return [clause.asks, start, clause.polite ? "please" : null, rest, predicate.complement].filter(Boolean).join(" ");
}
function _englishRender(sentence: any, options: any, fragment = false): string {
    const main = _englishRenderClause(sentence.clause, options.negation);
    let body: string;
    if (sentence.condition != null) {
        const condition = _englishRenderClause(sentence.condition, options.negation);
        body = options.condition_position === "before" ? (fragment ? "if " : "If ") + condition + ", " + main : (fragment ? main : _englishStart(main)) + " if " + condition;
    } else body = fragment ? main : _englishStart(main);
    return fragment ? body : body + (sentence.clause.form === "question" ? "?" : ".");
}
function _englishSafeWord(word: string): boolean {
    return /^[\p{L}\p{N}_-]+(?![\s\S])/u.test(word) && /[\p{L}\p{N}]/u.test(word) && !["if", "when", "unless", "because", "although", "while", "that", "whether", "who", "whom", "whose", "which", "where", "as", "or", "and", "but", "not", "no", "never", "neither", "nor", "only", "just", "merely", "except", "rather", "instead", "so"].includes(word.toLowerCase());
}
function _englishDeterminer(word: string): boolean { return ["the", "a", "an", "this", "that", "these", "those", "my", "your", "our", "their", "his", "her", "its"].includes(word); }
function _englishAuxiliary(word: string): boolean { return ["can", "could", "may", "might", "must", "should", "will", "would", "do", "does", "did", "am", "is", "are", "was", "were", "have", "has", "had"].includes(word); }
function _englishAnalyzeSubject(words: string[]): boolean {
    if (!words.length) return false;
    if (["i", "you", "he", "she", "it", "we", "they"].includes(words[0].toLowerCase())) return words.length === 1;
    if (_englishDeterminer(words[0].toLowerCase())) return words.length >= 2 && words.slice(1).every(word => _englishSafeWord(word) && !_englishDeterminer(word.toLowerCase()) && !_englishAuxiliary(word.toLowerCase()) && !["i", "you", "he", "she", "it", "we", "they", "to"].includes(word.toLowerCase()));
    if (words.length === 1 && _englishSafeWord(words[0]) && /\p{L}/u.test(words[0]) && /[_0-9]/.test(words[0])) return true;
    return words.length <= 3 && words.every(word => _englishSafeWord(word) && /^\p{Lu}/u.test(word) && !_englishAuxiliary(word.toLowerCase()));
}
function _englishAgrees(auxiliary: string, words: string[]): boolean {
    if (words.length !== 1) return true;
    const agreementForms: any = ({i: ["am", "was", "do", "have"], you: ["are", "were", "do", "have"], we: ["are", "were", "do", "have"], they: ["are", "were", "do", "have"], he: ["is", "was", "does", "has"], she: ["is", "was", "does", "has"], it: ["is", "was", "does", "has"]} as any);
    const key = words[0].toLowerCase(), allowed = Object.hasOwn(agreementForms, key) ? agreementForms[key] : undefined;
    return allowed === undefined || !["am", "is", "are", "was", "were", "do", "does", "have", "has"].includes(auxiliary) || allowed.includes(auxiliary);
}
function _englishBeComplement(words: string[]): boolean {
    if (!words.length) return false;
    if (Object.values(_englishData.verbs).some((verb: any) => [verb.present_participle, verb.past_participle].includes(words[0]))) return true;
    if (_englishDeterminer(words[0]) || ["in", "on", "at", "near", "under", "above", "outside", "inside", "with", "without"].includes(words[0])) return words.length > 1;
    return ["ready", "late", "early", "available", "unavailable", "hungry", "thirsty", "open", "closed", "complete", "correct", "incorrect", "certain", "safe", "sure", "possible", "impossible", "necessary", "happy", "sad", "tired", "well", "ill", "here", "there", "alone", "able", "unable", "busy", "free", "valid", "invalid", "empty", "full", "active", "inactive", "online", "offline", "clear", "wrong", "right"].includes(words[0]);
}
function _englishPerfect(words: string[]): boolean { return words.length > 0 && (words[0] === "been" ? _englishBeComplement(words.slice(1)) : Object.values(_englishData.verbs).some((verb: any) => verb.past_participle === words[0])); }
function _englishBase(words: string[]): boolean {
    if (!words.length) return false;
    if (words[0] === "have" && words[1] === "to") return words.length > 2 && Object.hasOwn(_englishData.verbs, words[2]);
    return Object.hasOwn(_englishData.verbs, words[0]);
}
function _englishPredicate(auxiliary: string, words: string[]): boolean {
    if (!words.length || !words.every(_englishSafeWord)) return false;
    if (["do", "does", "did"].includes(auxiliary)) return _englishBase(words);
    if (["am", "is", "are", "was", "were"].includes(auxiliary)) return _englishBeComplement(words);
    if (["have", "has", "had"].includes(auxiliary)) return _englishPerfect(words);
    if (words[0] === "be") return _englishBeComplement(words.slice(1));
    if (words[0] === "have" && words.length > 1 && (words[1] === "been" || Object.values(_englishData.verbs).some((verb: any) => verb.past_participle === words[1]))) return _englishPerfect(words.slice(1));
    return _englishBase(words);
}
function _englishAnalyze(text: string): any {
    const trimmed = _englishTrim(text);
    if (!/[.?](?![\s\S])/.test(trimmed)) return null;
    const body = trimmed.slice(0, -1), question = trimmed.endsWith("?");
    if (/[\x00-\x08\x0a-\x1f\x7f-\x9f\u2028\u2029.?!]/u.test(body)) return null;
    const matches = [...body.matchAll(new RegExp("[^" + _englishSpace.slice(1, -1) + "]+", "gu"))], words = matches.map(match => match[0]);
    if (question) {
        if (!words.length || !_englishAuxiliary(words[0].toLowerCase())) return null;
        let found = 0;
        for (let end = 2; end < Math.min(words.length, 7); end++) if (_englishAnalyzeSubject(words.slice(1, end)) && _englishAgrees(words[0].toLowerCase(), words.slice(1, end)) && _englishPredicate(words[0].toLowerCase(), words.slice(end))) found++;
        return found === 1 ? {edit: null} : null;
    }
    let found: any = null;
    for (let index = 1; index < Math.min(words.length, 6); index++) {
        if (!_englishAnalyzeSubject(words.slice(0, index))) continue;
        const word = words[index], expansion = _englishData.negations.find((row: string[]) => row.slice(2).includes(word));
        let auxiliary: string, edit: any = null, start = index + 1;
        if (expansion) { auxiliary = expansion[0]; edit = [matches[index].index!, matches[index].index! + word.length, expansion[1]]; }
        else if (word === "cannot") { auxiliary = "can"; edit = [matches[index].index!, matches[index].index! + word.length, "can't"]; }
        else if (_englishAuxiliary(word)) {
            auxiliary = word;
            if (words[start] === "not") {
                if (word === "can") continue;
                const contracted = _englishContract(word);
                if (contracted !== undefined) edit = [matches[index].index!, matches[start].index! + words[start].length, contracted];
                start++;
            }
        } else continue;
        if (_englishAgrees(auxiliary, words.slice(0, index)) && _englishPredicate(auxiliary, words.slice(start))) {
            if (found !== null) return null;
            if (edit !== null) { const offset = text.length - _englishTrimStart(text).length; edit[0] += offset; edit[1] += offset; }
            found = {edit};
        }
    }
    return found ?? (_englishLexical(words) ? {edit: null} : null);
}
function _englishVary(value: any, options: any, random: () => number): string {
    if (options !== null && typeof options === "object" && !Array.isArray(options) && Object.keys(options).some(k => !["negation", "condition_order", "rendering"].includes(k))) return _englishStyle(value, options, random);
    options = _englishObject(options, ["negation", "condition_order", "rendering"], {negation: true, condition_order: true, rendering: {}});
    if (typeof options.negation !== "boolean" || typeof options.condition_order !== "boolean") throw new Error("variation controls must be booleans");
    const rendering = _englishRenderOptions(options.rendering);
    if (typeof value === "string") {
        const alternatives = _englishTextAlternatives(value, options);
        return alternatives.length ? [value, ...alternatives][Math.min(alternatives.length, Math.floor(random() * (alternatives.length + 1)))] : value;
    }
    const sentence = _englishSentence(value), original = _englishRender(sentence, rendering), alternatives = [original];
    const negative = sentence.clause.polarity === "negative" || sentence.condition != null && sentence.condition.polarity === "negative";
    const negativeQuestion = sentence.clause.form === "question" && sentence.clause.polarity === "negative";
    if (options.negation && negative && !negativeQuestion) {
        try { alternatives.push(_englishRender(sentence, {...rendering, negation: rendering.negation === "expanded" ? "contracted" : "expanded"})); }
        catch (error) { if (!(error instanceof _EnglishUnsupported)) throw error; }
    }
    if (options.condition_order && sentence.condition != null) alternatives.push(_englishRender(sentence, {...rendering, condition_position: rendering.condition_position === "before" ? "after" : "before"}));
    return alternatives.length > 1 ? alternatives[Math.min(alternatives.length - 1, Math.floor(random() * alternatives.length))] : original;
}
function _englishLocale(value: any): string { return _englishEnum(value, ["en-US", "en-GB", "en-CA", "en-AU", "en-IN"]); }
function _englishNumber(value: any, options: any): string {
    options = _englishObject(options, ["locale", "grouping", "fraction_digits"], {locale: "en-US", grouping: true, fraction_digits: null});
    const locale = _englishLocale(options.locale), precision = options.fraction_digits;
    if (typeof options.grouping !== "boolean" || precision !== null && (!Number.isInteger(precision) || precision < 0 || precision > 9)) throw new Error("invalid number options");
    if (typeof value === "number") { if (!Number.isFinite(value)) throw new Error("invalid number"); value = String(value); }
    value = _englishString(value);
    const match = /^([+-]?)([0-9]+)(?:\.([0-9]+))?(?:[eE]([+-]?[0-9]+))?(?![\s\S])/.exec(value);
    if (!match || value.length > 4096) throw new Error("invalid decimal");
    const sign = match[1], exponent = Number(match[4] ?? "0");
    if (!Number.isSafeInteger(exponent) || Math.abs(exponent) > 4096) throw new Error("decimal expansion too large");
    let integer = match[2], fraction = match[3] ?? "", digits = integer + fraction, point = integer.length + exponent;
    if (point <= 0 && 1 - point + digits.length > 4096 || point >= digits.length && point > 4096) throw new Error("decimal expansion too large");
    if (point < 0) { digits = "0".repeat(-point) + digits; point = 0; }
    if (point > digits.length) digits += "0".repeat(point - digits.length);
    integer = digits.slice(0, point).replace(/^0+/, "") || "0"; fraction = digits.slice(point);
    if (integer.length + fraction.length > 4096) throw new Error("decimal expansion too large");
    if (precision === null) fraction = fraction.replace(/0+(?![\s\S])/, "");
    else {
        const roundUp = fraction.length > precision && fraction[precision] >= "5";
        fraction = (fraction + "0".repeat(precision)).slice(0, precision);
        if (roundUp) {
            const combined = (integer + fraction).split("");
            let index = combined.length - 1;
            while (index >= 0 && combined[index] === "9") combined[index--] = "0";
            if (index >= 0) combined[index] = String(Number(combined[index]) + 1); else combined.unshift("1");
            const rounded = combined.join("");
            integer = precision ? rounded.slice(0, -precision) : rounded;
            fraction = precision ? rounded.slice(-precision) : "";
        }
    }
    const negative = sign === "-" && /[1-9]/.test(integer + fraction);
    if (options.grouping) {
        const parts = []; let width = 3;
        while (integer) { parts.push(integer.slice(-width)); integer = integer.slice(0, -width); if (locale === "en-IN") width = 2; }
        integer = parts.reverse().join(",");
    }
    return (negative ? "-" : "") + integer + (fraction ? "." + fraction : "");
}
function _englishDate(value: any, options: any): string {
    options = _englishObject(options, ["locale", "style"], {locale: "en-US", style: "long"});
    const locale = _englishLocale(options.locale), style = _englishEnum(options.style, ["short", "long"]);
    value = _englishString(value);
    if (!/^[0-9]{4}-[0-9]{2}-[0-9]{2}(?![\s\S])/.test(value)) throw new Error("invalid date");
    const [year, month, day] = value.split("-").map(Number), leap = year % 4 === 0 && (year % 100 !== 0 || year % 400 === 0);
    const days = [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    if (year < 1 || year > 9999 || month < 1 || month > 12 || day < 1 || day > days[month - 1]) throw new Error("invalid date");
    if (style === "short") { if (locale === "en-CA") return value; return locale === "en-US" ? `${String(month).padStart(2, "0")}/${String(day).padStart(2, "0")}/${String(year).padStart(4, "0")}` : `${String(day).padStart(2, "0")}/${String(month).padStart(2, "0")}/${String(year).padStart(4, "0")}`; }
    const name = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"][month - 1];
    return ["en-US", "en-CA"].includes(locale) ? `${name} ${day}, ${year}` : `${day} ${name} ${year}`;
}
function _englishTime(value: any, options: any): string {
    options = _englishObject(options, ["locale", "hour_cycle", "seconds"], {locale: "en-US", hour_cycle: null, seconds: false});
    const locale = _englishLocale(options.locale), cycle = options.hour_cycle === null ? locale === "en-GB" ? "h24" : "h12" : _englishEnum(options.hour_cycle, ["h12", "h24"]);
    if (typeof options.seconds !== "boolean") throw new Error("seconds must be boolean");
    value = _englishString(value);
    if (!/^[0-9]{2}:[0-9]{2}(?::[0-9]{2})?(?![\s\S])/.test(value)) throw new Error("invalid time");
    const parts = value.split(":").map(Number), [hour, minute] = parts, second = parts[2] ?? 0;
    if (hour > 23 || minute > 59 || second > 59) throw new Error("invalid time");
    let result = cycle === "h24" ? `${String(hour).padStart(2, "0")}:${String(minute).padStart(2, "0")}` : `${hour % 12 || 12}:${String(minute).padStart(2, "0")}`;
    if (options.seconds) result += `:${String(second).padStart(2, "0")}`;
    if (cycle === "h12") result += hour < 12 ? " AM" : " PM";
    return result;
}
function _language_english(operation: string, args: any[], random: () => number): any {
    const arities: any = {realize: [1, 2], vary: [1, 3], combine: [2, 3], format_number: [1, 2], format_date: [1, 2], format_time: [1, 2]};
    if (!Object.hasOwn(arities, operation) || !Array.isArray(args) || args.length < arities[operation][0] || args.length > arities[operation][1]) throw new Error("invalid English call");
    if (operation === "realize") return _englishRender(_englishSentence(args[0]), _englishRenderOptions(args.length > 1 ? args[1] : {}));
    if (operation === "vary") {
        if (args.length > 2) {
            const draws = _englishArray(args[2]);
            let at = 0;
            random = () => at < draws.length ? draws[at++] : 0.5;
        }
        return _englishVary(args[0], args.length > 1 ? args[1] : {}, random);
    }
    if (operation === "combine") {
        const sentences = _englishArray(args[0]).map(value => _englishSentence(value)), relation = _englishEnum(args[1], ["and", "but", "or", "because"]), options = _englishRenderOptions(args.length > 2 ? args[2] : {});
        if (sentences.length < 2 || relation === "because" && sentences.length !== 2 || sentences.some(sentence => sentence.clause.form !== "statement" || sentence.condition != null)) throw new Error("invalid proposition combination");
        if (relation === "because") return "Because " + _englishRender(sentences[1], options, true) + ", " + _englishRender(sentences[0], options, true) + ".";
        const separator = ", " + relation + " ";
        return _englishRender(sentences[0], options).slice(0, -1) + separator + sentences.slice(1).map(sentence => _englishRender(sentence, options, true)).join(separator) + ".";
    }
    if (operation === "format_number") return _englishNumber(args[0], args.length > 1 ? args[1] : {});
    if (operation === "format_date") return _englishDate(args[0], args.length > 1 ? args[1] : {});
    return _englishTime(args[0], args.length > 1 ? args[1] : {});
}
function _englishLexical(words: string[]): boolean {
    let found = 0;
    for (let index = 1; index < Math.min(words.length, 6); index++) {
        if (!_englishAnalyzeSubject(words.slice(0, index)) || !words.slice(index).every(_englishSafeWord)) continue;
        const pronoun = index === 1 ? words[0].toLowerCase() : null;
        const valid = Object.values(_englishData.verbs).some((verb: any) => verb.base !== "be" && (words[index] === verb.past || (["he", "she", "it"].includes(pronoun ?? "") ? words[index] === verb.third_person_singular : ["i", "you", "we", "they"].includes(pronoun ?? "") ? words[index] === verb.base : [verb.base, verb.third_person_singular].includes(words[index]))));
        if (valid) found++;
    }
    return found === 1;
}
function _englishInitialCase(text: string, question: boolean, upper: boolean): string {
    const end = text.indexOf(" ") === -1 ? text.length : text.indexOf(" "), first = text.slice(0, end), lower = first.toLowerCase(), tail = text.slice(end + 1);
    const pronoun = ["you", "we", "they", "he", "she", "it"].includes(lower), determiner = _englishDeterminer(lower) && /^\p{Ll}/u.test(tail), auxiliary = question && _englishAuxiliary(lower);
    if (!(pronoun || determiner || auxiliary) || !/^[\x00-\x7f]+(?![\s\S])/.test(first)) return text;
    return (upper ? text[0].toUpperCase() : text[0].toLowerCase()) + text.slice(1);
}
function _englishTextAlternatives(text: string, options: any): string[] {
    if (!options.negation && !options.condition_order) return [];
    const edits: any[] = [], trimmed = _englishTrim(text), leading = text.length - _englishTrimStart(text).length, trailing = _englishTrimEnd(text).length;
    let reordered: string | null = null, conditional: any = null;
    if (/[.?](?![\s\S])/.test(trimmed)) {
        const body = trimmed.slice(0, -1), punctuation = trimmed.slice(-1);
        if (!/[\x00-\x1f\x7f-\x9f\u2028\u2029.?!]/u.test(body)) {
            if ((body.startsWith("If ") || body.startsWith("if ")) && body.slice(3).includes(", ")) {
                const split = body.indexOf(", ", 3), condition = body.slice(3, split), main = body.slice(split + 2);
                if (condition && main && !main.includes(",")) conditional = {condition, main, conditionOffset: leading + 3, mainOffset: leading + split + 2, punctuation, before: true};
            } else if (body.includes(" if ")) {
                const split = body.indexOf(" if "), main = body.slice(0, split), condition = body.slice(split + 4);
                if (condition && main && !condition.includes(",") && !main.includes(",")) conditional = {condition, main, conditionOffset: leading + split + 4, mainOffset: leading, punctuation, before: false};
            }
        }
    }
    if (conditional !== null) {
        const {condition, main, conditionOffset, mainOffset, punctuation, before} = conditional;
        for (const [clause, ending, offset] of [[condition, ".", conditionOffset], [main, punctuation, mainOffset]]) {
            const analysis = _englishAnalyze(clause + ending);
            if (analysis === null) return [];
            if (analysis.edit !== null) { const [start, end, replacement] = analysis.edit; edits.push([offset + start, offset + end, replacement]); }
        }
        if (options.condition_order) {
            const adjusted = _englishInitialCase(main, punctuation === "?", before), changed = before ? adjusted + " if " + condition + punctuation : "If " + condition + ", " + adjusted + punctuation;
            reordered = text.slice(0, leading) + changed + text.slice(trailing);
        }
    } else {
        const segments = [...text.matchAll(new RegExp("[^.?]*(?:\\?" + _englishSpace + "*|\\.(?:" + _englishSpace + "+|$))", "gu"))];
        if (!segments.length || segments.map(segment => segment[0]).join("") !== text) return [];
        for (const [index, segment] of segments.entries()) {
            if (index && _englishTrimEnd(segments[index - 1][0]).endsWith(".") && /^\p{Lowercase}/u.test(segment[0]) && !/[\n\r\u0085\u2028\u2029]/u.test(segments[index - 1][0])) return [];
            const analysis = _englishAnalyze(segment[0]);
            if (analysis === null) return [];
            if (analysis.edit !== null) { const [start, end, replacement] = analysis.edit; edits.push([segment.index! + start, segment.index! + end, replacement]); }
        }
    }
    edits.sort((a, b) => a[0] - b[0]);
    const alternatives: string[] = [];
    if (options.negation) for (const contracts of [false, true]) {
        let changed = text;
        for (const [start, end, replacement] of [...edits].reverse()) {
            const targetContracts = !_englishData.negations.some((row: string[]) => row[1] === replacement);
            if (targetContracts === contracts) changed = changed.slice(0, start) + replacement + changed.slice(end);
        }
        if (changed !== text && !alternatives.includes(changed)) alternatives.push(changed);
    }
    if (reordered !== null && reordered !== text && !alternatives.includes(reordered)) alternatives.push(reordered);
    return alternatives;
}

function _englishAsciiLower(text: string): string { return text.replace(/[A-Z]/g, c => c.toLowerCase()); }
function _englishStyleOptions(value: any): any {
    const data = _englishData.styles;
    const options = _englishObject(value, Object.keys(data.defaults));
    if (options.style != null) _englishEnum(options.style, Object.keys(data.presets));
    const result = {...(options.style != null ? data.presets[options.style] : data.defaults)};
    const optional = ['style','negation','condition_order','contractions','shorthand','casual','slang','reductions','fragments','warmth','soften_requests','punctuation','casing'];
    for (const [key, value] of Object.entries(options)) if (value !== null || !optional.includes(key)) result[key] = value;
    for (const key of optional.slice(1,-2)) if (typeof result[key] !== 'boolean') throw new Error('style controls must be booleans');
    _englishEnum(result.punctuation, ['preserve','omit_period','exclamation','expressive']);
    _englishEnum(result.casing, ['preserve','lowercase']);
    result.rendering = _englishRenderOptions(result.rendering);
    result.typos = _englishObject(result.typos, ['probability','max_errors','kinds'], data.defaults.typos);
    for (const value of [result.probability,result.typos.probability]) if (typeof value !== 'number' || !Number.isFinite(value) || value < 0 || value > 1) throw new Error('invalid style probability');
    for (const value of [result.max_changes,result.typos.max_errors]) if (typeof value !== 'number' || !Number.isInteger(value) || value < 0 || value > 16) throw new Error('invalid style budget');
    for (const kind of _englishArray(result.typos.kinds)) _englishEnum(kind, ['common','omission','transposition','repetition']);
    result.protected = [..._englishArray(result.protected)];
    if (result.protected.some((term: any) => !_englishString(term))) throw new Error('empty protected term');
    result.alternatives = _englishArray(result.alternatives).map((family: any) => {
        family = _englishObject(family, ['from','to']);
        if (!_englishTrim(_englishString(family.from)) || !_englishArray(family.to).length || family.to.some((s: any) => !_englishTrim(_englishString(s)))) throw new Error('empty phrase alternatives');
        return family;
    });
    return result;
}
function _englishStyleProtected(text: string, terms: string[]): [number,number][] {
    const ranges: [number,number][] = [];
    for (const term of terms) {
        let start = text.indexOf(term);
        while (start >= 0) { ranges.push([start,start+term.length]); start = text.indexOf(term,start+term.length); }
    }
    let quoted: [number,string] | null = null;
    for (let i=0; i<text.length;) {
        const char = String.fromCodePoint(text.codePointAt(i)!);
        if (quoted !== null) { if (char === quoted[1]) { ranges.push([quoted[0],i+char.length]); quoted = null; } }
        else if (['"','`','“','‘'].includes(char) || char === "'" && (i === 0 || !/[\p{L}\p{N}]/u.test([...text.slice(0,i)].at(-1)!))) {
            quoted = [i,char === '“' ? '”' : char === '‘' ? '’' : char];
        }
        i += char.length;
    }
    if (quoted !== null) ranges.push([quoted[0],text.length]);
    for (const match of text.matchAll(new RegExp('[^'+_englishSpace.slice(1,-1)+']+', 'gu'))) {
        const core = match[0].replace(/[.,!?;)\]]+$/u, '');
        if (/[\p{N}@/\\_\-:.={}]/u.test(core)) ranges.push([match.index!,match.index!+core.length]);
    }
    return ranges;
}
function _englishStyleCase(source: string, replacement: string): string {
    return source && /\p{Lu}/u.test([...source][0]) && replacement && replacement.charCodeAt(0) < 128 ? replacement[0].toUpperCase()+replacement.slice(1) : replacement;
}
function _englishStyleBoundary(text: string, start: number, end: number): boolean {
    const word = (c: string) => c.codePointAt(0)! > 127 || /[\p{L}\p{N}_'’\-]/u.test(c);
    return (start === 0 || !word([...text.slice(0,start)].at(-1)!)) && (end === text.length || !word([...text.slice(end)][0]));
}
function _englishStyleStart(text: string, start: number): boolean {
    const before = _englishTrimEnd(text.slice(0,start));
    return !before || '.!?\n'.includes(before.at(-1)!);
}
function _englishStyleCandidates(text: string, options: any): any[] {
    const data = _englishData.styles, protectedRanges = _englishStyleProtected(text, options.protected), edits: any[] = [];
    const lowered = (term: string) => _englishAsciiLower(term.slice(0,1))+term.slice(1);
    const casedRanges = _englishStyleProtected(text, options.protected.filter((term: string) => lowered(term) === term || !options.protected.includes(lowered(term))));
    const push = (rule: string, start: number, end: number, replacement: string, stage: number) => {
        if (text.slice(start,end) !== replacement && !(rule === 'casing:lowercase' ? casedRanges : protectedRanges).some(([a,b]) => start < b && a < end)) {
            const edit = {rule,start,end,replacement,stage};
            if (!edits.some(e => e.rule === rule && e.start === start && e.end === end && e.replacement === replacement && e.stage === stage)) edits.push(edit);
        }
    };
    const lower = _englishAsciiLower(text);
    for (const rule of data.rules) {
        if (!options[rule.category]) continue;
        let cursor = 0;
        while (cursor <= text.length) {
            const start = lower.indexOf(_englishAsciiLower(rule.from),cursor);
            if (start < 0) break;
            let stop = start+rule.from.length;
            cursor = stop;
            const source = text.slice(start,stop);
            if (![rule.from,_englishStyleCase('A',rule.from),_englishAsciiLower(rule.from)].includes(source)) continue;
            const initial = _englishStyleStart(text,start);
            if (!rule.from.endsWith(' ') && !_englishStyleBoundary(text,start,stop) || rule.from.endsWith(' ') && !initial) continue;
            const tail = text.slice(stop), found = tail.search(/[.?!\n]/), end = found < 0 ? tail.length : found, body = tail.slice(0,end);
            const words: string[] = body.match(new RegExp('[^'+_englishSpace.slice(1,-1)+']+', 'gu')) ?? [];
            const full = !_englishTrim(tail) || /^[.!?]/.test(tail), guard = rule.guard;
            let valid = false;
            if (guard === 'phrase') valid = true;
            else if (guard === 'initial') valid = initial;
            else if (guard === 'opening') valid = initial && (full || tail.startsWith(','));
            else if (guard === 'full') valid = initial && full;
            else if (guard === 'base') valid = initial && _englishPredicate('will',words) && !words.some(w => ['if','whether'].includes(w)) && (!rule.from.endsWith('going to') || !['work','school','college','church','bed','sleep','shop','practice'].includes(words[0]));
            else if (guard === 'progressive') valid = initial && _englishPredicate('am',words) && tail[end] !== '?' && /^[a-z]/.test(tail) && words.length > 0 && Object.values(_englishData.verbs).some((v: any) => words[0] === v.present_participle) && !words.some(w => ['not','if','and','but','or','because'].includes(w));
            else if (guard === 'request') valid = initial && words.length > 0 && tail[end] === '.' && !/[,;:]/.test(body) && !words.some(w => ['if','and','or','not'].includes(w));
            else if (guard.startsWith('aux:')) valid = initial && _englishPredicate(guard.slice(4),words);
            if (!valid) continue;
            let replacement = _englishStyleCase(source,rule.to);
            if (guard === 'progressive') { replacement = text[stop].toUpperCase(); stop++; }
            if (guard === 'request') { replacement += body+'?'; stop += end+1; }
            push(rule.id,start,stop,replacement,rule.stage);
        }
    }
    if (options.negation) {
        for (const match of text.matchAll(/[^.?!\n]*[.?!\n]|[^.?!\n]+$/g)) {
            const analysis = _englishAnalyze(match[0]);
            if (analysis?.edit) {
                const [a,b,replacement] = analysis.edit;
                if (replacement.includes("'")) push('negation:contract',match.index!+a,match.index!+b,replacement,0);
            }
        }
    }
    if (options.condition_order) for (const alternative of _englishTextAlternatives(text,{negation:false,condition_order:true})) push('condition:order',0,text.length,alternative,0);
    options.alternatives.forEach((family: any,index: number) => {
        let start = text.indexOf(family.from);
        while (start >= 0) {
            const end = start+family.from.length;
            if (_englishStyleBoundary(text,start,end)) family.to.forEach((replacement: string,choice: number) => push(`authored:${index}:${choice}`,start,end,replacement,1));
            start = text.indexOf(family.from,end);
        }
    });
    const end = _englishTrimEnd(text).length;
    if (end) {
        const mark = text[end-1], before = text.slice(0,end-1), words = before.match(new RegExp('[^'+_englishSpace.slice(1,-1)+']+', 'gu')) ?? [], last = words.at(-1) ?? '';
        const terminal = mark === '.' && !!last && !last.includes('.') && !data.abbreviations.includes(_englishAsciiLower(last));
        if (options.punctuation === 'omit_period' && terminal) push('punctuation:omit_period',end-1,end,'',3);
        else if (options.punctuation === 'exclamation' && terminal) push('punctuation:exclamation',end-1,end,'!',3);
        else if (options.punctuation === 'expressive' && (terminal || mark === '!' && !before.endsWith('!'))) push('punctuation:expressive',end-1,end,'!!',3);
    }
    if (options.casing === 'lowercase' && options.realized) {
        let previous = '';
        for (const match of text.matchAll(new RegExp('[^'+_englishSpace.slice(1,-1)+']+', 'gu'))) {
            const core = match[0].replace(/[.,!?;)\]]+$/u, '');
            const abbreviated = previous.endsWith('.') && data.abbreviations.includes(_englishAsciiLower(previous.slice(0,-1)));
            if (/^[A-Z][a-z]*$/.test(core) && !abbreviated && _englishStyleStart(text,match.index!)) push('casing:lowercase',match.index!,match.index!+core.length,_englishAsciiLower(core),3);
            previous = match[0];
        }
    }
    if (options.casing === 'lowercase') for (const pronoun of data.contractions) {
        let start = text.indexOf(pronoun);
        while (start >= 0) {
            const end = start+pronoun.length;
            if (_englishStyleBoundary(text,start,end)) push('casing:lowercase',start,end,_englishAsciiLower(pronoun),3);
            start = text.indexOf(pronoun,end);
        }
    }
    for (const match of text.matchAll(/[A-Za-z]+/g)) {
        const start = match.index!, end = start+match[0].length, word = match[0], lower = _englishAsciiLower(word);
        if (!(data.words.includes(lower) || data.case_words.includes(lower)) || !_englishStyleBoundary(text,start,end)) continue;
        if (options.casing === 'lowercase') push('casing:lowercase',start,end,lower,3);
        if (!data.words.includes(lower) || word === 'could' || word.length < 5 || word !== lower || options.typos.probability === 0) continue;
        for (const kind of options.typos.kinds) {
            let replacement: string | undefined;
            if (kind === 'common') replacement = data.typos.find(([a,b]: string[]) => a === word)?.[1];
            else if (kind === 'omission') replacement = word.slice(0,2)+word.slice(3);
            else if (kind === 'transposition' && word[1] !== word[2]) replacement = word[0]+word[2]+word[1]+word.slice(3);
            else if (kind === 'repetition') replacement = word.slice(0,2)+word[1]+word.slice(2);
            if (replacement !== undefined && !data.words.includes(replacement) && !Object.values(_englishData.verbs).some((v: any) => Object.values(v).includes(replacement))) push('typo:'+kind,start,end,replacement,4);
        }
    }
    const compare = (a: string,b: string) => a < b ? -1 : a > b ? 1 : 0;
    return edits.sort((a,b) => a.stage-b.stage || a.start-b.start || compare(a.rule,b.rule) || compare(a.replacement,b.replacement));
}
function _englishStyle(value: any, supplied: any, random: () => number, details = false): any {
    const options = _englishStyleOptions(supplied);
    let text: string;
    if (typeof value === 'string') text = value;
    else {
        const sentence = _englishSentence(value);
        text = _englishRender(sentence,options.rendering);
        options.realized = true;
        for (const clause of [sentence.clause,...(sentence.condition != null ? [sentence.condition] : [])]) {
            const subject = clause.subject.text;
            if (!['i','you','he','she','it','we','they'].includes(_englishAsciiLower(subject))) options.protected.push(subject,_englishStyleCase('A',subject));
        }
    }
    const edits: any[] = [];
    let budget = options.max_changes, gate: boolean | null = null;
    for (let stage=0; options.max_changes && stage<=4; stage++) {
        if (!budget && stage !== 3) continue;
        let candidates = _englishStyleCandidates(text,options).filter(e => e.stage === stage);
        if (!candidates.length) continue;
        let limit = stage === 3 ? candidates.length : budget;
        if (stage < 4) {
            if (gate === null) gate = options.probability === 1 || options.probability > 0 && random() < options.probability;
            if (!gate) continue;
        } else {
            limit = Math.min(budget,options.typos.max_errors);
            const probability = options.typos.probability;
            if (!limit || probability === 0 || probability < 1 && random() >= probability) continue;
        }
        for (let i=0; i<limit; i++) {
            if (!candidates.length) break;
            const index = stage === 3 || candidates.length === 1 ? 0 : Math.min(candidates.length-1,Math.floor(random()*candidates.length));
            const edit = candidates.splice(index,1)[0], {start,end,replacement} = edit;
            candidates = candidates.filter(e => !(start < e.end && e.start < end));
            const difference = replacement.length-(end-start);
            for (const other of candidates) if (other.start >= end) {other.start += difference; other.end += difference;}
            edits.push({rule:edit.rule,range:{start:new TextEncoder().encode(text.slice(0,start)).length,end:new TextEncoder().encode(text.slice(0,end)).length},replacement,stage:edit.stage});
            text = text.slice(0,start)+replacement+text.slice(end);
            if (stage !== 3) budget--;
        }
    }
    return details ? {text,edits} : text;
}

"#;

/// The runtime text for one language.
///
/// It stands alone, so a scorer file can carry it. An agent's runtime module also
/// gets `_english`, which hands the agent's values and random source to it, and
/// reads the data from the module [`data`] gives.
pub(crate) fn source(lang: ScorerLang, agent: bool) -> String {
    let data = super::english::runtime_data().to_string();
    match lang {
        ScorerLang::Python => format!(
            "import json as _english_json\nimport re as _english_re\nimport math as _english_math\n\nclass _EnglishData:\n    data = {}\n\n{}\n{}",
            if agent {
                DATA.to_string()
            } else {
                format!("_english_json.loads({})", serde_json::to_string(&data).unwrap())
            },
            PY_ENGLISH,
            if agent {
                "def _english(operation, args, random_source):\n    return _language_english(operation, _value(args), lambda: _draw(random_source))\n"
            } else {
                ""
            }
        ),
        ScorerLang::Typescript => format!(
            "const _englishData: any = {};\n{}\n{}",
            if agent { DATA } else { &data },
            TS_ENGLISH,
            if agent {
                "function _english(operation: string, args: unknown[], randomSource: any): any { return _language_english(operation, _serialize(args), () => _draw(randomSource)); }\n"
            } else {
                ""
            }
        ),
    }
}

// the name the data is held by in its own module
const DATA: &str = "ENGLISH";

/// The verb forms, negations and styles the runtime reads, as a module of one language.
pub(crate) fn data(lang: ScorerLang) -> (&'static str, String) {
    // a value written over lines the way the language writes it
    fn written(value: &serde_json::Value, lang: ScorerLang, depth: usize, out: &mut String) {
        use serde_json::Value;
        let pad = "    ".repeat(depth + 1);
        let close = "    ".repeat(depth);
        match value {
            Value::Null if lang == ScorerLang::Python => out.push_str("None"),
            Value::Bool(value) if lang == ScorerLang::Python => out.push_str(if *value { "True" } else { "False" }),
            // a list of words stays on one line where it fits, and fills lines where it does not
            Value::Array(items) if items.iter().all(|item| item.is_string() || item.is_number()) => {
                let words: Vec<String> = items.iter().map(Value::to_string).collect();
                let whole = words.join(", ");
                if pad.len() + whole.len() <= 96 {
                    out.push_str(&format!("[{whole}]"));
                } else {
                    out.push('[');
                    let mut line = String::new();
                    for word in words {
                        if !line.is_empty() && pad.len() + line.len() + word.len() > 96 {
                            out.push_str(&format!("\n{pad}{}", line.trim_end()));
                            line.clear();
                        }
                        line.push_str(&word);
                        line.push_str(", ");
                    }
                    out.push_str(&format!("\n{pad}{}\n{close}]", line.trim_end()));
                }
            }
            Value::Array(items) => {
                out.push_str("[\n");
                for item in items {
                    out.push_str(&pad);
                    written(item, lang, depth + 1, out);
                    out.push_str(",\n");
                }
                out.push_str(&close);
                out.push(']');
            }
            Value::Object(fields) if fields.is_empty() => out.push_str("{}"),
            Value::Object(fields) => {
                out.push_str("{\n");
                for (key, value) in fields {
                    out.push_str(&pad);
                    out.push_str(&serde_json::to_string(key).unwrap());
                    out.push_str(": ");
                    written(value, lang, depth + 1, out);
                    out.push_str(",\n");
                }
                out.push_str(&close);
                out.push('}');
            }
            value => out.push_str(&value.to_string()),
        }
    }
    let mut text = String::new();
    written(&super::english::runtime_data(), lang, 0, &mut text);
    let module = match lang {
        ScorerLang::Python => format!("{DATA} = {text}\n"),
        ScorerLang::Typescript => format!("export const {DATA}: any = {text};\n"),
    };
    (DATA, module)
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;
    use crate::mocking::data::{self, Distribution};
    use crate::providers::{Provider, With, braintrust, world};
    use serde_json::{Value, json};
    use std::{
        io::Write,
        process::{Command, Stdio},
        time::{Duration, UNIX_EPOCH},
    };

    fn literal(value: &Value) -> String {
        match value {
            Value::Object(fields) => format!(
                "{{{}}}",
                fields
                    .iter()
                    .map(|(key, value)| format!("{key}: {}", literal(value)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Value::Array(items) => format!("[{}]", items.iter().map(literal).collect::<Vec<_>>().join(", ")),
            value => value.to_string(),
        }
    }

    // the world provider without the rule that keeps a shape from calling what its kinds compute with,
    // so the test reaches each function with the values a kind would hand it
    #[derive(Clone, Copy)]
    struct Open;

    impl crate::providers::Bundle for Open {
        const ID: &'static str = "world";
    }

    impl crate::providers::Contributor for Open {
        fn schema(&self) -> bts_lang::ProviderSchema<'static> {
            world::SCHEMA
        }

        fn functions(&self) -> &'static [crate::mocking::Function] {
            world::Bundle.functions()
        }

        fn internal(&self) -> &'static [&'static str] {
            world::Bundle.internal()
        }

        fn guidance(&self) -> crate::providers::Guidance {
            world::Bundle.guidance()
        }
    }

    fn native(operation: &str, args: &[Value]) -> Value {
        let source = format!(
            "(language_root:task{{name: \"language\"}} {{output: {operation} ({}), input: language.input}});\n(language:agent {{input: null, output: language_root.output}});\n(language)-|:control|->(language_root);",
            args.iter().map(literal).collect::<Vec<_>>().join(", ")
        );
        let model = With(braintrust::Bundle, Open)
            .compile(&source)
            .unwrap_or_else(|error| panic!("{source}: {error:?}"));
        match data::generate(
            model,
            1,
            Duration::from_secs(1),
            Distribution::Even,
            UNIX_EPOCH + Duration::from_secs(10),
            42,
            &(),
        ) {
            Ok(batch) => json!({"value":batch.events[0].output.as_ref().unwrap().project(&()).unwrap()}),
            Err(_) => json!({"error":true}),
        }
    }

    #[test]
    fn portable_english_matches_native_values_errors_and_text_alternatives() {
        let sentence = json!({"clause":{"subject":{"text":"constructor"},"predicate":{"verb":"write","complement":"letters"},"tense":"past","aspect":"perfect"}});
        let cause = json!({"clause":{"subject":{"text":"Maya"},"predicate":{"verb":"arrive"},"tense":"past"}});
        let mut cases = vec![
            ("realize", vec![sentence.clone()]),
            ("combine", vec![json!([sentence.clone(), cause.clone()]), json!("because")]),
            (
                "realize",
                vec![json!({"clause":{"subject":{"text":"toString"},"predicate":{"verb":"constructor"}}})],
            ),
            ("realize", vec![sentence.clone(), json!({"negation":"informal"})]),
            (
                "vary",
                vec![
                    json!("Constructor is not ready."),
                    json!({"negation":false,"condition_order":false}),
                ],
            ),
            ("vary", vec![json!("The guest cannot leave."), json!({"negation":null})]),
        ];
        for value in ["2024-02-29", "1900-02-29", "0000-01-01", "2026-11-10\n"] {
            for locale in ["en-US", "en-GB", "en-CA", "en-AU", "en-IN", "fr-FR"] {
                cases.push(("format_date", vec![json!(value), json!({"locale":locale})]));
            }
        }
        for value in ["00:05:09", "23:59", "24:00", "12:00\n"] {
            cases.push(("format_time", vec![json!(value), json!({"locale":"en-AU","seconds":true})]));
        }
        for value in [
            "1234567.895",
            "-0.004",
            "9.995",
            "1e-8",
            "0e4096",
            "1e-4096",
            "1\n",
            ".5",
            "5.",
        ] {
            cases.push((
                "format_number",
                vec![json!(value), json!({"locale":"en-IN","fraction_digits":2})],
            ));
        }
        for precision in [json!(true), json!(1.0), json!(1.5), Value::Null, json!(10)] {
            cases.push(("format_number", vec![json!(2.675), json!({"fraction_digits":precision})]));
        }
        for tense in ["present", "past", "future"] {
            for aspect in ["simple", "progressive", "perfect", "perfect_progressive"] {
                for form in ["statement", "question"] {
                    let mut value = sentence.clone();
                    value["clause"]["tense"] = json!(tense);
                    value["clause"]["aspect"] = json!(aspect);
                    value["clause"]["form"] = json!(form);
                    value["clause"]["polarity"] = json!("negative");
                    cases.push(("realize", vec![value, json!({"negation":"contracted"})]));
                }
            }
        }
        // a command and a question word, with what each refuses
        for (form, asks, person, polarity, modal) in [
            ("command", Value::Null, "second", "positive", Value::Null),
            ("command", Value::Null, "second", "negative", Value::Null),
            ("command", Value::Null, "third", "positive", Value::Null),
            ("command", Value::Null, "second", "positive", json!("can")),
            ("question", json!("how"), "first", "positive", Value::Null),
            ("question", json!("why"), "first", "negative", json!("can")),
            ("statement", json!("how"), "first", "positive", Value::Null),
            ("question", json!("which"), "first", "positive", Value::Null),
        ] {
            for negation in ["expanded", "contracted"] {
                let mut value = sentence.clone();
                value["clause"]["subject"] = json!({"text": if person == "second" { "you" } else if person == "first" { "I" } else { "the guest" }, "person": person});
                value["clause"]["tense"] = json!("present");
                value["clause"]["aspect"] = json!("simple");
                value["clause"]["form"] = json!(form);
                value["clause"]["asks"] = asks.clone();
                value["clause"]["polarity"] = json!(polarity);
                value["clause"]["modal"] = modal.clone();
                cases.push(("realize", vec![value, json!({"negation":negation})]));
            }
        }
        let texts = [
            "I won't leave. They cannot stay.",
            "I cannot leave.They cannot stay.",
            "I cannot leave. they cannot stay.",
            "I cannot leave. api_v2 cannot stay.",
            "I cannot leave? They cannot stay.",
            "Can they leave?They cannot stay.",
            "Can they leave? they cannot stay.",
            "I cannot leave.\nthey cannot stay.",
            "I cannot leave.They cannot stay.",
            "I cannot leave. Καλλιόπη cannot stay.",
            "If the guest arrives late, can they check in?",
            "Can they check in if the guest arrives late?",
            "  If Maya has finished, api_v2 will update résumé_ID-42.\n",
            "Constructor is not ready.",
            "They cannot\u{001c}leave.",
            "\u{feff}They cannot leave.",
            "\u{0085}They cannot leave.\u{00a0}",
            "I can't leave. She's gone.",
        ];
        let expected = json!({"calls":cases.iter().map(|(op,args)|native(op,args)).collect::<Vec<_>>(),"texts":texts.iter().map(|text|super::super::english::text_alternatives(text,&super::super::english::VariationOptions{negation:true,condition_order:true})).collect::<Vec<_>>()});
        let input = json!({"calls":cases,"texts":texts}).to_string();
        for lang in [ScorerLang::Python, ScorerLang::Typescript] {
            let trailer = if lang == ScorerLang::Python {
                r#"
data = _english_json.load(__import__('sys').stdin)
results = []
for operation, args in data['calls']:
    try: results.append({'value':_language_english(operation,args,lambda:0.0)})
    except Exception: results.append({'error':True})
print(_english_json.dumps({'calls':results,'texts':[_english_text_alternatives(text,{'negation':True,'condition_order':True}) for text in data['texts']]}))
"#
            } else {
                r#"
import {readFileSync} from 'node:fs';
const data = JSON.parse(readFileSync(0,'utf8'));
const calls = data.calls.map(([operation,args]: any) => {try {return {value:_language_english(operation,args,()=>0)};} catch {return {error:true};}});
console.log(JSON.stringify({calls,texts:data.texts.map((text:string)=>_englishTextAlternatives(text,{negation:true,condition_order:true}))}));
"#
            };
            let source = format!("{}\n{trailer}", source(lang, false));
            let path = std::env::temp_dir().join(format!(
                "bts-english-runtime-{}.{}",
                uuid::Uuid::new_v4(),
                if lang == ScorerLang::Python { "py" } else { "mts" }
            ));
            std::fs::write(&path, source).unwrap();
            let mut child = Command::new(if lang == ScorerLang::Python { "python3" } else { "node" })
                .arg(&path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
            let output = child.wait_with_output().unwrap();
            std::fs::remove_file(path).unwrap();
            assert!(
                output.status.success(),
                "{lang:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
            for (index, case) in cases.iter().enumerate() {
                assert_eq!(actual["calls"][index], expected["calls"][index], "{lang:?}: {case:?}");
            }
            assert_eq!(actual["texts"], expected["texts"], "{lang:?} text alternatives");
        }
    }
}
