-- | Code scope: whether the views show all code or only production code.
-- |
-- | The server drops modules of test and benchmark components when a read
-- | carries `scope=production` (see server API.Scope). Every API read from
-- | this page carries the scope (CE2.Data.Loader.fetchJson).
-- |
-- | The scope is fixed for the life of the page. Changing it stores the new
-- | choice in localStorage and reloads the page, so every view refetches its
-- | data under the new scope. The default is production only.
module CE2.Data.CodeScope
  ( CodeScope(..)
  , codeScope
  , scopeParam
  , toggleCodeScope
  , isNonProduction
  ) where

import Prelude

import Data.Maybe (Maybe(..))
import Effect (Effect)

-- | The set of modules the views cover.
data CodeScope = AllCode | ProductionCode

derive instance eqCodeScope :: Eq CodeScope

foreign import storedScope :: String
foreign import storeScopeAndReload :: String -> Effect Unit

-- | The scope of this page, read once when the page loads.
codeScope :: CodeScope
codeScope = if storedScope == "all" then AllCode else ProductionCode

-- | The value of the `scope` query parameter for a scope.
scopeParam :: CodeScope -> String
scopeParam = case _ of
  AllCode -> "all"
  ProductionCode -> "production"

-- | Switch to the other scope: store it and reload the page.
toggleCodeScope :: Effect Unit
toggleCodeScope = storeScopeAndReload $ scopeParam case codeScope of
  AllCode -> ProductionCode
  ProductionCode -> AllCode

-- | A module's component kind marks test or benchmark code. Views use this
-- | to mute such modules when all code is shown.
isNonProduction :: Maybe String -> Boolean
isNonProduction = case _ of
  Just "test" -> true
  Just "bench" -> true
  _ -> false
