// bench_web's debuggee: a small ASP.NET controller app, the shape of Jellyfin's
// `SystemController` stop (an injected interface-typed service, `ControllerBase` members, a
// request's headers) with none of its size. Written 2026-11-02 on a cloud box where Jellyfin
// could not be built; difftest/tools/bench_web.py drives it.
using Microsoft.AspNetCore.Mvc;

var builder = WebApplication.CreateBuilder(args);
builder.Services.AddControllers();
builder.Services.AddSingleton<IAppHost, AppHost>();
var app = builder.Build();
app.MapControllers();
app.Run("http://127.0.0.1:8097");

public interface IAppHost { int HttpPort { get; } string FriendlyName { get; } Version ApplicationVersion { get; } }
public class AppHost : IAppHost
{
    private readonly IConfiguration _config;
    public AppHost(IConfiguration config) => _config = config;
    public int HttpPort => _config.GetValue<int?>("HttpPort") ?? 8097;
    public string FriendlyName => System.Net.Dns.GetHostName();
    public Version ApplicationVersion => typeof(AppHost).Assembly.GetName().Version!;
}

[ApiController]
[Route("[controller]")]
public class SystemController : ControllerBase
{
    private readonly IAppHost _appHost;
    public SystemController(IAppHost appHost) => _appHost = appHost;

    [HttpGet("Steps")]
    public async Task<int> GetSteps()
    {
        var total = 0; // BREAK: steps
        total += _appHost.HttpPort;
        await Task.Yield();
        total += Request.Headers.Count;
        var name = _appHost.FriendlyName;
        await Task.Delay(1);
        total += name.Length;
        total += await Task.FromResult(3);
        total *= 2;
        return total;
    }

    [HttpGet("Info")]
    public string GetInfo() => _appHost.FriendlyName + " " + Request.Path.Value; // BREAK: controller
}
