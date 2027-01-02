"""Prelude injected into each session VM once."""

Source = r"""
local Env = (type(getgenv) == "function" and getgenv()) or _G
if type(Env.AndRove) ~= "table" or Env.AndRove.Move == nil then
  local Vim = game:GetService("VirtualInputManager")
  local Held = { W = false, A = false, S = false, D = false }
  local function Clamp(N)
    N = tonumber(N) or 0
    if N > 1 then return 1 end
    if N < -1 then return -1 end
    return N
  end
  local function Key(Name, Down)
    if Held[Name] == Down then return end
    Held[Name] = Down
    Vim:SendKeyEvent(Down, Enum.KeyCode[Name], false, game)
  end
  local Api = {}
  function Api.Move(X, Z)
    X = Clamp(X)
    Z = Clamp(Z)
    local W, A, S, D = false, false, false, false
    if math.sqrt(X * X + Z * Z) >= 0.3 then
      local Sector = math.floor(math.atan2(X, -Z) * (180 / math.pi) / 45 + 0.5) % 8
      if Sector == 0 then W = true
      elseif Sector == 1 then W, D = true, true
      elseif Sector == 2 then D = true
      elseif Sector == 3 then S, D = true, true
      elseif Sector == 4 then S = true
      elseif Sector == 5 then S, A = true, true
      elseif Sector == 6 then A = true
      else W, A = true, true
      end
    end
    Key("W", W)
    Key("A", A)
    Key("S", S)
    Key("D", D)
  end
  function Api.Jump()
    Vim:SendKeyEvent(true, Enum.KeyCode.Space, false, game)
    task.delay(0.12, function()
      Vim:SendKeyEvent(false, Enum.KeyCode.Space, false, game)
    end)
  end
  function Api.Chat(Text)
    Text = tostring(Text or "")
    local Service = game:GetService("TextChatService")
    local Folder = Service:FindFirstChild("TextChannels")
    local General = Folder and Folder:FindFirstChild("RBXGeneral")
    if General and General.SendAsync then
      return General:SendAsync(Text)
    end
    local Events = game:GetService("ReplicatedStorage"):FindFirstChild("DefaultChatSystemChatEvents")
    local Say = Events and Events:FindFirstChild("SayMessageRequest")
    if Say then
      Say:FireServer(Text, "All")
      return
    end
    error("This game has no chat")
  end
  Env.AndRove = Api
end
"""
