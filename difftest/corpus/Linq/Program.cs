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
                          $"toSort={toSort.Count}"); // BREAK: linq
    }
}

public sealed class Address(string city)
{
    public string City = city;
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
