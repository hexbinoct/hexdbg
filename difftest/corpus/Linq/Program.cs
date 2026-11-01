namespace Linq;

/// <summary>
/// M5's LINQ half. Two things about this program are the whole reason it exists.
///
/// <para><b>It uses LINQ, and that is not decoration.</b> Measured 2026-09-19: in a program
/// that never calls a LINQ operator, <c>System.Linq.dll</c> is never loaded, so no arm can
/// resolve <c>Where</c> at all — sharpdbg's Roslyn says "are you missing an assembly
/// reference?" and hexdbg's extension-method scan, which walks every loaded module, has
/// nothing to find. A debugger cannot make an assembly load without running code. So the
/// only way to ask a LINQ question of a debugger is to ask it of a program that already
/// answers one.</para>
///
/// <para><b>Every answer is also a local, and that is this file's real contribution.</b>
/// Neither oracle can be trusted here — netcoredbg cannot parse a lambda and sharpdbg
/// evaluates one by loading a compiled assembly into the debuggee — so the suite would be
/// diffing two debuggers with no third opinion. Computing each answer in the program turns
/// the expected value into ordinary data that all four arms read identically at the stop.
/// <c>evaluate("nums.Count(n =&gt; n &gt; 3)")</c> is then checked against a number the
/// <em>program</em> produced, which is a better oracle than any debugger in the suite.</para>
/// </summary>
public static class Program
{
    public static void Main()
    {
        var nums = new List<int> { 5, 3, 9, 1, 7 };
        var words = new[] { "delta", "al", "charlie", "bo" };

        // Eager operators: they enumerate the source and allocate nothing, which is why the
        // design reaches them first. Each one is the expected value for the expression that
        // spells it, and the name says which.
        var anyOver8 = nums.Any(n => n > 8);
        var allOver0 = nums.All(n => n > 0);
        var countOver3 = nums.Count(n => n > 3);
        var firstOver4 = nums.First(n => n > 4);
        var lastOver4 = nums.Last(n => n > 4);
        var sumAll = nums.Sum();
        var maxAll = nums.Max();
        var minAll = nums.Min();
        var contains9 = nums.Contains(9);
        var elementAt2 = nums.ElementAt(2);
        var countNoPredicate = nums.Count();
        var longestWord = words.Max(w => w.Length);
        var shortWords = words.Count(w => w.Length < 3);

        // Lazy operators: each allocates an iterator, and a terminal operator allocates or
        // enumerates one. They are here to be refused with a sentence that names the
        // allocation, until the evaluator-owned heap question is answered.
        var whereCount = nums.Where(n => n > 3).Count();
        var selectSum = nums.Select(n => n * 2).Sum();
        var orderedFirst = nums.OrderBy(n => n).First();
        var takenSum = nums.Take(2).Sum();

        // Predicates over OBJECTS: the lambda's parameter is a class instance, and the body
        // reaches into it -- a field, an auto-property's backing field, a computed property,
        // a member of a member, a string's Length. List<T>'s own Find* and Exists are used
        // rather than Enumerable's because they call the predicate straight from a loop over
        // _items, where Enumerable's operators on a List<T> first take the TryGetSpan fast
        // path and stop at a JIT placeholder before any lambda runs.
        var people = new List<Person>
        {
            new("Ann", 34, new Address("Oslo")),
            new("Bo", 27, new Address("Lima")),
            new("Cyd", 41, new Address("Oslo")),
        };
        var indexOver40 = people.FindIndex(p => p.Age > 40);
        var anyTwoLetterName = people.Exists(p => p.Name.Length == 2);
        var lastInOslo = people.FindLastIndex(p => p.Home.City == "Oslo");
        var indexInitialC = people.FindIndex(p => p.Initial == 'C');
        var youngest = people.Find(p => p.Age < 30);
        // A CALL on the parameter (2026-09-25): the receiver is the value the predicate was
        // handed, not a name in the frame, and the call binds its overload and runs the
        // way a call on a local does. Which calls answer is a property of the bodies, not
        // of the binder. StartsWith(string) is kept as the recorded refusal: it reaches
        // CompareInfo.IsPrefix and stops taking the address of the literal "B", a string
        // the evaluation holds as text. Every other string method with an argument stops
        // at a wall too (StartsWith(char) reads _firstChar, which ICorDebug will not hand
        // over; EndsWith(char), Contains, Equals and IndexOf reach an Unsafe placeholder;
        // ToUpper would store the culture's lazily-made TextInfo into the debuggee). What
        // answers: the user's own method with a parameter, ToString on a primitive member,
        // String.ToString (which returns this), and ToString on a primitive parameter.
        var anyStartsWithB = people.Exists(p => p.Name.StartsWith("B"));
        var firstOver30 = people.FindIndex(p => p.IsOlderThan(30));
        var indexAge27 = people.FindIndex(p => p.Age.ToString() == "27");
        var anyNameIsBo = people.Exists(p => p.Name.ToString() == "Bo");
        var lastSpelt7 = nums.Last(n => n.ToString() == "7");
        // StartsWith(char) reads String._firstChar, answered from the text in hand as
        // _stringLength is (EVALUATOR.md section 8 question 9, taken 2026-09-28).
        var indexStartsC = people.FindIndex(p => p.Name.StartsWith('C'));
        // The parameter INSIDE an argument (2026-09-28): an operator over it, a chain from
        // it, the parameter itself, an index by it, and a nested lambda reading the outer
        // one. The binder evaluates an argument against the frame, which has never heard of
        // p; the lambda scope is what it asks first.
        var allOlderThanSelfLess1 = people.TrueForAll(p => p.IsOlderThan(p.Age - 1));
        var olderThanCityTimes10 = people.FindIndex(p => p.IsOlderThan(p.Home.City.Length * 10));
        var indexOfYoungest = people.FindIndex(p => ReferenceEquals(p, youngest));
        var wordByNameLength = people.FindIndex(p => words[p.Name.Length - 2].Length > 2);
        var indexOfOldest = people.FindIndex(p => people.TrueForAll(q => q.Age <= p.Age));
        var someoneTenOlder = people.FindIndex(p => people.Exists(q => q.Age > p.Age + 10));
        var nameStartsWithCity = people.Exists(p => p.Name.StartsWith(p.Home.City));
        // Throws under a catch (2026-09-28), the interpreter's catch rule checked live: the
        // user's own catch around a division, and around a lambda that divides (the -1s are
        // what the program's catch made of it); and a lambda that throws where CoreLib's
        // sort catches the comparison's exception to wrap it, which today stops at a JIT
        // placeholder before any comparison runs. toSort is sorted by nothing but the
        // debugger.
        var agePerNine = youngest.AgePer(9);
        var agePerZero = youngest.AgePer(0);
        var applyPerNine = youngest.Apply(p => p.Age / 9);
        var applyPerZero = youngest.Apply(p => p.Age / (p.Age - 27));
        var toSort = new List<string> { "ccc", "a", "bb" };

        // Sum/Max/Min/Average over an ITERATOR (2026-10-26): each asks the iterator the
        // previous operator built `source.GetType() == typeof(T[])` (and `List<T>`) before it
        // enumerates -- `Object.GetType()` on an object only the evaluation has, answered in
        // the interpreter (EVALUATOR.md section 8, the LINQ intermediates entry). One source per
        // element type whose operator CoreLib writes separately: int, long, double (Max/Min
        // with NaN handling), decimal, and int? (whose operators the evaluator does not bind
        // yet: type inference over an `int?[]`), over a List and an array (`ListWhereIterator`
        // and `ArrayWhereIterator`), an OrderBy (which stops at a delegate comparison first),
        // and an empty sequence, where Max/Min/Average throw and Sum is zero.
        var bigs = new[] { 3_000_000_000L, 5L, 7L };
        var ratios = new List<double> { 0.5, 2.25, 1.5 };
        var prices = new[] { 1.5m, 2.25m, 10m };
        var maybes = new int?[] { 4, null, 8 };
        var whereSumAge = people.Where(p => p.Age > 30).Sum(p => p.Age);
        var selectMax = nums.Select(x => x * 2).Max();
        var selectMin = nums.Select(n => n * 2).Min();
        var whereSum = nums.Where(n => n > 2).Sum();
        var whereAverage = nums.Where(n => n > 2).Average();
        var orderedMax = nums.OrderBy(n => n).Max();
        var agesAverage = people.Select(p => p.Age).Average();
        var bigsSum = bigs.Where(b => b > 4).Sum();
        var bigsMax = bigs.Where(b => b > 4).Max();
        var bigsAverage = bigs.Where(b => b > 4).Average();
        var ratiosSum = ratios.Where(r => r > 1).Sum();
        var ratiosMax = ratios.Where(r => r > 1).Max();
        var ratiosMin = ratios.Where(r => r > 1).Min();
        var pricesSum = prices.Skip(1).Sum();
        var pricesMax = prices.Skip(1).Max();
        var pricesAverage = prices.Skip(1).Average();
        // A decimal LAMBDA PARAMETER (2026-10-26): `p > 2` is decimal's own operator over the
        // literal converted to decimal, and `p * 2` keeps decimal's scale (4.50, not 4.5).
        var pricesWhereSum = prices.Where(p => p > 2).Sum();
        var pricesWhereMax = prices.Where(p => p > 2).Max();
        var pricesWhereAverage = prices.Where(p => p > 2).Average();
        var pricesDoubledSum = prices.Select(p => p * 2).Sum();
        var maybesSum = maybes.Take(3).Sum();
        var maybesMax = maybes.Take(3).Max();
        var maybesNoneMax = maybes.Where(m => m > 100).Max();
        var emptySum = nums.Where(n => n > 100).Sum();
        var emptyMax = Thrown(() => nums.Where(n => n > 100).Max());
        var emptyAverage = Thrown(() => nums.Where(n => n > 100).Average());
        // Generic method type INFERENCE with a lambda (2026-10-26, C# 12.6.3): T from a T[]
        // argument, then the lambda checked against Predicate<T>; and TResult from the return
        // type of a call in the lambda's body (output type inference).
        var pricesIndexOver2 = Array.FindIndex(prices, p => p > 2);
        var wordsIndexOver3 = Array.FindIndex(words, w => w.Length > 3);
        var pricesFirstText = prices.Select(p => p.ToString()).First();
        var numsLastText = nums.Select(n => n.ToString()).Last();
        // STRUCT lambda parameters (2026-10-26): a DateTime and a user's struct reach the
        // lambda as a copy only the evaluation holds. A member is read through the copy (a
        // field, a computed property's getter run against it), a call binds on the copy, and an
        // operator between two of them is the one the type declares.
        var dates = new List<DateTime> { new(2025, 3, 9), new(2024, 5, 1), new(2026, 1, 2) };
        var spots = new List<Spot> { new(1, 2), new(6, 1), new(4, 7) };
        var dateIndex2025 = dates.FindIndex(d => d.Year == 2025);
        var dateIndexAfterFirst = dates.FindIndex(d => d > dates[0]);
        var spotIndexXOver3 = spots.FindIndex(s => s.X > 3);
        var spotIndexTotal11 = spots.FindIndex(s => s.Total == 11);
        var spotIndexDot = spots.FindIndex(s => s.Dot(s) > 50);
        var spotIndexBeyond = spots.FindIndex(s => s > spots[0]);
        var spotsWideYSum = spots.Where(s => s.X > 3).Sum(s => s.Y);
        var datesMonthSum = dates.Select(d => d.Month).Sum();
        // A copy's DECIMAL member, an operator over a copy NESTED in &&, a lambda that ANSWERS
        // a struct, and a method of a COMPUTED int (2026-10-26): `s.Price` is a decimal as a
        // decimal local is, and a pattern's constant converts to it; `s > spots[0]` is Spot's
        // operator inside the `&&`; `s => s` hands the struct to the iterator, shown as a copy;
        // `n.CompareTo(5)` runs Int32's own body with the computed int as `this`.
        var spotIndexPriceOver10 = spots.FindIndex(s => s.Price > 10);
        var spotsPriceSum = spots.Sum(s => s.Price);
        var spotIndexPricePattern = spots.FindIndex(s => s.Price is > 10);
        var spotIndexBeyondWide = spots.FindIndex(s => s > spots[0] && s.X > 3);
        var spotsFirstCopy = spots.Select(s => s).First();
        var datesLastCopy = dates.Select(d => d).Last();
        var numsComparedSum = nums.Select(n => n.CompareTo(5)).Sum();
        // A lambda body that is a member chain THROUGH A NULL, and one that answers a STRUCT the
        // program holds through a live parameter (2026-10-26). `roamers`' second element has no
        // Home, so `p.Home.City` throws NullReferenceException where the delegate is invoked --
        // in FindIndex at that element, in Select's Last() (which runs the selector on the last
        // element alone); First() never reaches it. `t.Start` is a DateTime field of a class
        // element: the lambda answers that struct, a read-only copy of the program's.
        var roamers = new List<Person> { new("Dee", 52, new Address("Rome")), new("Eli", 19, null!) };
        var trips = new List<Trip> { new("north", new DateTime(2025, 6, 1), null), new("south", new DateTime(2026, 2, 14), null) };
        trips[0].Next = trips[1];
        var roamersIndexLima = Thrown(roamers, r => r.FindIndex(p => p.Home.City == "Lima"));
        var roamersFirstCity = roamers.Select(p => p.Home.City).First();
        var roamersLastCity = Thrown(roamers, r => r.Select(p => p.Home.City).Last());
        var tripsNextNextLast = Thrown(trips, r => r.Select(t => t.Next.Next).Last());
        var tripsFirstStart = trips.Select(t => t.Start).First();
        var tripsLastStart = trips.Select(t => t.Start).Last();
        var tripsConvertedNext = Thrown(trips, r => r.ConvertAll(t => t.Next.Next).Count);
        var tripsFirstNextDay = trips.Select(t => t.Start.AddDays(1)).First();

        Console.WriteLine($"[linq] any={anyOver8} all={allOver0} count={countOver3} " +
                          $"first={firstOver4} last={lastOver4} sum={sumAll} max={maxAll} " +
                          $"min={minAll} has9={contains9} at2={elementAt2} n={countNoPredicate} " +
                          $"longest={longestWord} short={shortWords} " +
                          $"where={whereCount} select={selectSum} ordered={orderedFirst} " +
                          $"take={takenSum} over40={indexOver40} twoLetter={anyTwoLetterName} " +
                          $"lastOslo={lastInOslo} initialC={indexInitialC} youngest={youngest.Name} " +
                          $"startsB={anyStartsWithB} over30={firstOver30} age27={indexAge27} " +
                          $"nameBo={anyNameIsBo} spelt7={lastSpelt7} startsC={indexStartsC} " +
                          $"selfLess1={allOlderThanSelfLess1} city10={olderThanCityTimes10} " +
                          $"youngestAt={indexOfYoungest} wordAt={wordByNameLength} " +
                          $"oldestAt={indexOfOldest} tenOlder={someoneTenOlder} " +
                          $"startsCity={nameStartsWithCity} per9={agePerNine} per0={agePerZero} " +
                          $"apply9={applyPerNine} apply0={applyPerZero} " +
                          $"toSort={toSort.Count} whereSumAge={whereSumAge} selectMax={selectMax} " +
                          $"selectMin={selectMin} whereSum={whereSum} whereAverage={whereAverage} " +
                          $"orderedMax={orderedMax} agesAverage={agesAverage} bigsSum={bigsSum} " +
                          $"bigsMax={bigsMax} bigsAverage={bigsAverage} ratiosSum={ratiosSum} " +
                          $"ratiosMax={ratiosMax} ratiosMin={ratiosMin} pricesSum={pricesSum} " +
                          $"pricesMax={pricesMax} pricesAverage={pricesAverage} pricesWhereSum={pricesWhereSum} " +
                          $"pricesWhereMax={pricesWhereMax} pricesWhereAverage={pricesWhereAverage} " +
                          $"pricesDoubledSum={pricesDoubledSum} maybesSum={maybesSum} " +
                          $"maybesMax={maybesMax} maybesNoneMax={maybesNoneMax} emptySum={emptySum} " +
                          $"emptyMax={emptyMax} emptyAverage={emptyAverage} " +
                          $"pricesIndexOver2={pricesIndexOver2} wordsIndexOver3={wordsIndexOver3} " +
                          $"pricesFirstText={pricesFirstText} numsLastText={numsLastText} " +
                          $"dateIndex2025={dateIndex2025} dateIndexAfterFirst={dateIndexAfterFirst} " +
                          $"spotIndexXOver3={spotIndexXOver3} spotIndexTotal11={spotIndexTotal11} " +
                          $"spotIndexDot={spotIndexDot} spotIndexBeyond={spotIndexBeyond} " +
                          $"spotsWideYSum={spotsWideYSum} datesMonthSum={datesMonthSum} " +
                          $"spotIndexPriceOver10={spotIndexPriceOver10} spotsPriceSum={spotsPriceSum} " +
                          $"spotIndexPricePattern={spotIndexPricePattern} spotIndexBeyondWide={spotIndexBeyondWide} " +
                          $"spotsFirstCopy={spotsFirstCopy.X},{spotsFirstCopy.Y} datesLastCopy={datesLastCopy:yyyy-MM-dd} " +
                          $"numsComparedSum={numsComparedSum} roamersIndexLima={roamersIndexLima} " +
                          $"roamersFirstCity={roamersFirstCity} roamersLastCity={roamersLastCity} " +
                          $"tripsNextNextLast={tripsNextNextLast} tripsFirstStart={tripsFirstStart:yyyy-MM-dd} " +
                          $"tripsLastStart={tripsLastStart:yyyy-MM-dd} tripsConvertedNext={tripsConvertedNext} " +
                          $"tripsFirstNextDay={tripsFirstNextDay:yyyy-MM-dd}"); // BREAK: linq
    }

    /// <summary>What a call threw, as the expected value for an expression that throws.</summary>
    static string Thrown(Func<object> f)
    {
        try
        {
            return $"returned {f()}";
        }
        catch (Exception e)
        {
            return $"{e.GetType().FullName}: {e.Message}";
        }
    }

    /// <summary>The same, handed its source rather than capturing it: a captured local is
    /// hoisted into the closure and moves every local after it in the Locals scope, which
    /// re-opens recorded rows that have nothing to do with it (2026-10-26).</summary>
    static string Thrown<T>(T source, Func<T, object> f) => Thrown(() => f(source));
}

public sealed class Address(string city)
{
    public string City = city;
}

/// <summary>A user's struct for a lambda parameter held as a copy: an auto-property (a
/// backing field), a plain field, a computed property, a method taking another of itself, and
/// an operator.</summary>
public readonly struct Spot(int x, int y)
{
    public int X { get; } = x;
    public readonly int Y = y;
    public int Total => X + Y;
    /// <summary>A decimal member, stored and computed (2026-10-26): read on a copy as the
    /// decimal it is, as a decimal local or parameter is.</summary>
    public readonly decimal Fee = y * 0.25m;
    public decimal Price => X * 2.5m;
    public int Dot(Spot other) => X * other.X + Y * other.Y;
    public static bool operator >(Spot a, Spot b) => a.Total > b.Total;
    public static bool operator <(Spot a, Spot b) => a.Total < b.Total;
}

/// <summary>A class element holding a struct (2026-10-26): `t => t.Start` answers the
/// program's DateTime through a live parameter, and `t => t.Next.Next` reads through a null.</summary>
public sealed class Trip(string name, DateTime start, Trip? next)
{
    public string Name = name;
    public DateTime Start = start;
    public Trip? Next = next;
}

public sealed class Person(string name, int age, Address home)
{
    public string Name { get; } = name;
    public int Age = age;
    public Address Home = home;
    /// <summary>A computed property: no backing field, so reading it runs the getter.</summary>
    public char Initial => Name[0];
    /// <summary>A method with a parameter, for a call on a lambda parameter that binds an
    /// overload the way a call on a local does and runs the user's own IL.</summary>
    public bool IsOlderThan(int age) => Age > age;
    /// <summary>A method that handles its own exception: dividing by zero is caught and
    /// answered -1. A debugger that reports the division as thrown is wrong; one that
    /// cannot run catch handlers has to refuse (the interpreter's catch rule).</summary>
    public int AgePer(int years)
    {
        try
        {
            return Age / years;
        }
        catch (DivideByZeroException)
        {
            return -1;
        }
    }
    /// <summary>Calls the function it is handed inside its own try, answering -1 for a
    /// division by zero: a LAMBDA that throws under a catch, the rule's other half.</summary>
    public int Apply(Func<Person, int> f)
    {
        try
        {
            return f(this);
        }
        catch (DivideByZeroException)
        {
            return -1;
        }
    }
}

/// <summary>
/// Appended (built 2026-10-24, taken 2026-10-31), so no line above moves: LINQ's span fast path over empty storage and
/// over an array. <c>TryGetSpan</c> takes a <c>List</c>'s or an array's elements as a span
/// built from <c>MemoryMarshal.GetArrayDataReference</c> -- for an empty array "where element
/// 0 would have been", which is never read -- and <c>Unsafe.Add</c> by the start.
/// <c>Spans.Empty.Any(n =&gt; n &gt; 0)</c> is false, <c>Spans.Empty.All(...)</c> true,
/// <c>Spans.NoInts.Count(...)</c> 0, <c>Spans.Some.Count(n =&gt; n &gt; 5)</c> 2 and
/// <c>Spans.Some.First(n =&gt; n &gt; 5)</c> 8. Initialised by a module initializer, so every
/// mode reads the same values at the stop; nothing here prints.
/// </summary>
public static class Spans
{
    public static readonly List<int> Empty = new List<int>();
    public static readonly int[] NoInts = Array.Empty<int>();
    public static readonly int[] Some = { 4, 8, 15 };

    /// <summary>Explicit, so the type is not <c>beforefieldinit</c> and <c>Touch</c> runs it.</summary>
    static Spans()
    {
    }

    internal static void Touch()
    {
    }
}

internal static class SpansInitializer
{
    [System.Runtime.CompilerServices.ModuleInitializer]
    internal static void Initialize() => Spans.Touch();
}
